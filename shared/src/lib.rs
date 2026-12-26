//! Types shared by the Pi service and the browser.
//!
//! Three frames are used everywhere:
//! - **face**: millimetres on the part, origin top left, x right, y down.
//! - **galvo**: millimetres in the laser field, origin at the centre. In the camera
//!   picture +x points up and +y points left.
//! - **picture**: pixels of the full video frame.

pub mod camera;
pub mod doc;
pub mod script;

pub use camera::*;
pub use doc::*;
pub use script::*;

use serde::{Deserialize, Serialize};
use ws_bridge::WsEndpoint;

pub const BUILD_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILD_GIT_HASH: &str = env!("STARPRESS_GIT_HASH");
pub const BUILD_GIT_FULL: &str = env!("STARPRESS_GIT_FULL");
pub const BUILD_LABEL: &str = concat!(
    "v",
    env!("CARGO_PKG_VERSION"),
    " · ",
    env!("STARPRESS_GIT_HASH")
);

pub struct AppSocket;

impl WsEndpoint for AppSocket {
    const PATH: &'static str = "/ws";
    type ServerMsg = ServerMsg;
    type ClientMsg = ClientMsg;
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    pub fn distance(self, other: Point) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// Axis aligned box, in whichever frame the field says.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    pub min: Point,
    pub max: Point,
}

impl Bounds {
    pub fn of(points: impl IntoIterator<Item = Point>) -> Option<Self> {
        let mut points = points.into_iter();
        let first = points.next()?;
        Some(points.fold(
            Self {
                min: first,
                max: first,
            },
            |b, p| Self {
                min: Point::new(b.min.x.min(p.x), b.min.y.min(p.y)),
                max: Point::new(b.max.x.max(p.x), b.max.y.max(p.y)),
            },
        ))
    }
    pub fn width(&self) -> f64 {
        self.max.x - self.min.x
    }
    pub fn height(&self) -> f64 {
        self.max.y - self.min.y
    }
    pub fn centre(&self) -> Point {
        Point::new(
            (self.min.x + self.max.x) / 2.0,
            (self.min.y + self.max.y) / 2.0,
        )
    }
    pub fn corners(&self) -> [Point; 4] {
        [
            self.min,
            Point::new(self.max.x, self.min.y),
            self.max,
            Point::new(self.min.x, self.max.y),
        ]
    }
    pub fn grow(&self, by: f64) -> Self {
        Self {
            min: Point::new(self.min.x - by, self.min.y - by),
            max: Point::new(self.max.x + by, self.max.y + by),
        }
    }
    pub fn intersects(&self, other: &Bounds) -> bool {
        self.min.x < other.max.x
            && other.min.x < self.max.x
            && self.min.y < other.max.y
            && other.min.y < self.max.y
    }
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.min.x && p.x <= self.max.x && p.y >= self.min.y && p.y <= self.max.y
    }
}

/// Where the part lies: takes face millimetres to galvo millimetres.
///
/// The face is y-down as the camera sees it, so the map is
/// `galvo.x = x - (sin a * u + cos a * v)`, `galvo.y = y - (cos a * u - sin a * v)`
/// for a face point `(u, v)`. At angle 0 the face reads upright in the picture.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pose {
    /// Galvo position of the face origin.
    pub x: f64,
    pub y: f64,
    /// Clockwise turn of the part in the picture, radians.
    pub angle: f64,
}

impl Pose {
    pub fn to_galvo(&self, p: Point) -> Point {
        let (s, c) = self.angle.sin_cos();
        Point::new(self.x - (s * p.x + c * p.y), self.y - (c * p.x - s * p.y))
    }
    pub fn to_face(&self, g: Point) -> Point {
        let (s, c) = self.angle.sin_cos();
        let (a, b) = (self.x - g.x, self.y - g.y);
        Point::new(s * a + c * b, c * a - s * b)
    }
}

/// The projective map, row major 3 x 3, that takes four points to four others.
pub fn homography(from: [Point; 4], to: [Point; 4]) -> Option<[f64; 9]> {
    let mut m = [[0.0f64; 9]; 8];
    for (i, (p, q)) in from.iter().zip(to).enumerate() {
        m[2 * i] = [p.x, p.y, 1.0, 0.0, 0.0, 0.0, -p.x * q.x, -p.y * q.x, q.x];
        m[2 * i + 1] = [0.0, 0.0, 0.0, p.x, p.y, 1.0, -p.x * q.y, -p.y * q.y, q.y];
    }
    for c in 0..8 {
        let pivot = (c..8).max_by(|&a, &b| m[a][c].abs().total_cmp(&m[b][c].abs()))?;
        m.swap(c, pivot);
        if m[c][c].abs() < 1e-9 {
            return None;
        }
        let row = m[c];
        for (r, other) in m.iter_mut().enumerate() {
            if r != c {
                let k = other[c] / row[c];
                for (v, p) in other.iter_mut().zip(row) {
                    *v -= k * p;
                }
            }
        }
    }
    let mut h = [1.0; 9];
    for i in 0..8 {
        h[i] = m[i][8] / m[i][i];
    }
    h.iter().all(|v| v.is_finite()).then_some(h)
}

/// Applies a [`homography`].
pub fn project(h: &[f64; 9], p: Point) -> Point {
    let row = |i: usize| h[i] * p.x + h[i + 1] * p.y + h[i + 2];
    Point::new(row(0) / row(6), row(3) / row(6))
}

/// One tag as seen in the picture. Corners run clockwise from the tag's own top left,
/// the outer corners of its black border.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagSeen {
    pub id: u32,
    pub corners: [Point; 4],
    /// Whether the active tag map knows this tag.
    pub known: bool,
}

/// One tag on the part, corners in face millimetres in the same order as [`TagSeen`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagPlacement {
    pub id: u32,
    pub corners: [Point; 4],
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TagMap {
    pub tags: Vec<TagPlacement>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tracking {
    /// Clockwise turn of the part in the picture, radians.
    pub angle: f64,
    /// Residual of the fit in millimetres on the part.
    pub rms_mm: f64,
    pub tags_used: u32,
    /// How long the part has been still.
    pub still_ms: u32,
    /// Face millimetres to picture pixels, row major 3 x 3, for drawing overlays.
    pub face_to_picture: [f64; 9],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShotKind {
    /// Must be marked whole, in one shot, so nothing inside it has to line up.
    Graphic,
    /// Loose pieces that may be divided between shots wherever convenient.
    Sprinkle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shade {
    White,
    Silver,
    Grey,
    Dark,
}

/// One indivisible piece of a design, for drawing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtItem {
    pub kind: ShotKind,
    pub shade: Shade,
    /// SVG path data in face millimetres, even-odd or nonzero as `even_odd` says.
    pub path: String,
    pub even_odd: bool,
}

/// Everything drawn for a design. Large, so fetched once over HTTP from [`ART_PATH`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Art {
    pub design: String,
    /// Outline and holes of the part, SVG path data. Never marked.
    pub reference: String,
    pub items: Vec<ArtItem>,
}

pub const ART_PATH: &str = "/api/art";
pub const VIDEO_PATH: &str = "/api/video";
pub const DESIGNS_PATH: &str = "/api/designs";
pub const HEALTH_PATH: &str = "/api/health";
pub const STUDIO_IMPORT_SVG_PATH: &str = "/api/studio/import-svg";
pub const STUDIO_IMPORT_IMAGE_PATH: &str = "/api/studio/import-image";
pub const STUDIO_ASSETS_PATH: &str = "/api/studio/assets";
pub const STUDIO_PREVIEW_PATH: &str = "/api/studio/preview";
pub const STUDIO_EXPORT_SVG_PATH: &str = "/api/studio/export-svg";
pub const STUDIO_TEST_GRID_PATH: &str = "/api/studio/test-grid";
pub const STUDIO_PROJECTS_PATH: &str = "/api/studio/projects";
pub const STUDIO_HISTORY_PATH: &str = "/api/studio/history";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShotStatus {
    Waiting,
    Done,
    Skipped,
    /// Stopped part way. Never repeated without the operator asking.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shot {
    /// Never used again, not even by another job.
    pub id: u64,
    pub status: ShotStatus,
    /// Extent of the ink, face millimetres.
    pub bounds: Bounds,
    /// Indices into [`Art::items`].
    pub items: Vec<u32>,
    pub graphics: u32,
    pub seconds: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub design: DesignInfo,
    pub shots: Vec<Shot>,
    pub tags: TagMap,
    /// Pieces left out because a tag covers them.
    pub covered: Vec<u32>,
}

/// What the operator should do to bring the current shot into the field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Guidance {
    /// Slide the part this far in the picture, right and down, millimetres.
    pub right: f64,
    pub down: f64,
    /// Turn the part clockwise this much, radians. Zero when no turn is needed.
    pub turn: f64,
    pub fits: bool,
    /// Exactly the pieces the pedal would mark from here, indices into [`Art::items`].
    pub items: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step")]
pub enum Phase {
    /// No design loaded.
    Idle,
    /// Loaded, but the pedal does nothing.
    Disarmed,
    /// Armed, tags not found.
    FindPart,
    /// Armed, the shot does not fit the field yet.
    Position,
    /// Armed and fitting, but something still stands in the way.
    Settle {
        reason: String,
    },
    /// The next pedal press marks.
    Ready,
    /// Pedal released, last checks before the laser.
    Checking,
    Marking {
        done: f32,
    },
    Finished,
    /// Needs the operator to inspect the machine.
    Fault {
        id: u32,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub connected: bool,
    /// Why it is not connected.
    pub problem: Option<String>,
    pub simulated: bool,
    pub door_open: bool,
    pub pedal_down: bool,
    /// Live head Z-column height in controller motor counts (from 0xaa07 status).
    #[serde(default)]
    pub head_z: Option<i64>,
    /// Head Z-column height in motor counts recorded when the camera was calibrated.
    #[serde(default)]
    pub calibrated_z: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Calibration {
    /// Marking on a part is refused until the camera has been matched to the laser.
    Missing,
    /// Armed to mark the calibration grid on scrap.
    Running,
    Done,
}

/// Tags lie far outside the small calibration grid. Seeing them from this many places
/// measures the lens out there too.
pub const VIEWS_WANTED: u32 = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Live {
    pub phase: Phase,
    pub mode: WorkspaceMode,
    pub armed: bool,
    /// The operator chose to work with the door open for this session.
    pub door_ignored: bool,
    pub machine: Machine,
    pub calibration: Calibration,
    /// Exact radial-distortion camera model for pixel-accurate browser projection/rectification.
    pub camera_map: CameraMap,
    /// Operator viewpoint orientation (rotation + H/V flip) shared by camera preview and laser output.
    #[serde(default)]
    pub bed_orientation: BedOrientation,
    /// Picture size the pixel coordinates refer to.
    pub picture: (u32, u32),
    pub tags: Vec<TagSeen>,
    pub tracking: Option<Tracking>,
    pub guidance: Option<Guidance>,
    /// Views of the tags gathered towards [`VIEWS_WANTED`] before they are learned.
    pub views: u32,
    /// The shot being placed or marked.
    pub shot: Option<u64>,
    /// Laser field outline in the picture.
    pub field: Vec<Point>,
    /// True while tracing an outline with the red pilot pointer (laser off).
    pub framing: bool,
    /// Latest Studio document revision acknowledged by the server.
    pub studio_doc_version: u64,
    pub frames_per_second: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignInfo {
    pub name: String,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    Info,
    Good,
    Warning,
    Danger,
}

/// The pretend workbench, only used when the service runs with `--simulate`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bench {
    /// Galvo position of the middle of the part.
    pub centre: Point,
    /// Clockwise turn in the picture, radians.
    pub angle: f64,
    pub hand: bool,
    pub door_open: bool,
    pub pedal_down: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ServerMsg {
    Live(Box<Live>),
    Job { job: Option<Box<Job>> },
    Designs { names: Vec<String> },
    Bench { bench: Bench },
    Notice { level: Level, text: String },
    Document { doc: Box<Document> },
    StudioPreview { preview: Box<ToolpathPreview> },
}

/// The browser can prepare, arm and stop. Only the pedal fires.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ClientMsg {
    Load {
        design: String,
    },
    Close,
    Arm {
        ignore_door: bool,
    },
    Disarm,
    Stop,
    Select {
        shot: u64,
    },
    Skip {
        shot: u64,
    },
    /// Put a done, skipped or interrupted shot back in the queue.
    Redo {
        shot: u64,
    },
    /// Take the tags now in view as the map, with the face corners the operator
    /// placed in the picture, clockwise from the face's top left.
    LearnTags {
        face_corners: [Point; 4],
        /// The tags as shown while the corners were placed, to notice a part that moved.
        tags: Vec<TagSeen>,
    },
    /// Arm for marking the calibration grid on scrap.
    Calibrate {
        ignore_door: bool,
    },
    /// Calibrate the camera by stepping the safe red pilot pointer across the field (zero UV firing).
    CalibratePointer,
    /// The operator has inspected the machine after this fault.
    Inspected {
        fault: u32,
    },
    /// Move things on the pretend workbench.
    Bench {
        bench: Bench,
    },
    /// Switch between free-bed Studio mode and AprilTag multi-shot mode (always disarms).
    SetMode {
        mode: WorkspaceMode,
    },
    /// Replace the active Studio document (always disarms if armed).
    UpdateDocument {
        doc: Box<Document>,
    },
    /// Arm the physical pedal to mark/cut the compiled Studio document on the bed.
    ArmStudio {
        ignore_door: bool,
        #[serde(default)]
        ignore_calibration: bool,
    },
    /// Trace one or more closed polygons in bed mm with the safe red pilot pointer
    /// (empty stops framing).
    Frame {
        #[serde(default)]
        polygon: Vec<Point>,
        #[serde(default)]
        polygons: Vec<Vec<Point>>,
    },
    /// Rotate or flip the Studio bed & live camera view together (always disarms, no re-calibration).
    SetBedOrientation {
        orientation: BedOrientation,
    },
    /// Clear simulated laser marks on the virtual workbench (`--simulate` only).
    ClearBenchMarks,
}

impl ClientMsg {
    /// Stop red-pointer framing without disarming.
    pub fn frame_stop() -> Self {
        Self::Frame {
            polygon: Vec::new(),
            polygons: Vec::new(),
        }
    }

    /// Trace one or more closed polygons in bed mm with the safe red pilot pointer.
    pub fn frame_polygons(polygons: Vec<Vec<Point>>) -> Self {
        if polygons.len() == 1 {
            Self::Frame {
                polygon: polygons.into_iter().next().unwrap_or_default(),
                polygons: Vec::new(),
            }
        } else {
            Self::Frame {
                polygon: Vec::new(),
                polygons,
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportResponse {
    pub doc: Document,
    pub added_ids: Vec<ObjId>,
    pub warnings: Vec<String>,
}

/// Which laser parameter varies along an axis of a generated material test grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestGridAxis {
    SpeedMmS,
    Khz,
    QUs,
    Passes,
    PitchMm,
}

impl TestGridAxis {
    pub fn label(self) -> &'static str {
        match self {
            Self::SpeedMmS => "Speed (mm/s)",
            Self::Khz => "Freq (kHz)",
            Self::QUs => "Q-Pulse (us)",
            Self::Passes => "Passes",
            Self::PitchMm => "Pitch (mm)",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::SpeedMmS => "mm/s",
            Self::Khz => "kHz",
            Self::QUs => "us",
            Self::Passes => "x",
            Self::PitchMm => "mm",
        }
    }
}

/// Request payload for generating a calibrated UV material test matrix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestGridRequest {
    pub name: String,
    pub x_axis: TestGridAxis,
    pub x_min: f64,
    pub x_max: f64,
    pub cols: u8,
    pub y_axis: TestGridAxis,
    pub y_min: f64,
    pub y_max: f64,
    pub rows: u8,
    /// Square swatch side length in mm.
    pub cell_mm: f64,
    /// Gap between adjacent swatches in mm.
    pub gap_mm: f64,
    /// Base pen settings for parameters not being swept.
    pub base_pen: LaserPen,
    /// Base fill parameters (ignored if `contour_only` is true).
    pub fill: FillParams,
    pub contour_only: bool,
    /// Draw crisp axis titles & tick values using the bundled vector font.
    pub include_labels: bool,
}

impl Default for TestGridRequest {
    fn default() -> Self {
        Self {
            name: "UV Material Test".into(),
            x_axis: TestGridAxis::SpeedMmS,
            x_min: 100.0,
            x_max: 1000.0,
            cols: 5,
            y_axis: TestGridAxis::QUs,
            y_min: 4.0,
            y_max: 20.0,
            rows: 4,
            cell_mm: 6.0,
            gap_mm: 2.0,
            base_pen: LaserPen::cf_white(),
            fill: FillParams::default(),
            contour_only: false,
            include_labels: true,
        }
    }
}

/// Summary metadata for a saved Studio workspace project on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub name: String,
    pub objects: usize,
    pub modified_unix_s: u64,
}

/// Shop-floor audit record for a Studio marking or cutting run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub timestamp_unix_s: u64,
    pub doc_name: String,
    pub doc_version: u64,
    pub passes: usize,
    pub strokes: usize,
    pub polylines: usize,
    pub elapsed_seconds: f64,
    /// One of `"completed"`, `"stopped"`, or `"fault"`.
    pub outcome: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub git_hash: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Point, b: Point) {
        assert!(a.distance(b) < 1e-9, "{a:?} {b:?}");
    }

    #[test]
    fn build_metadata_is_populated() {
        assert!(!BUILD_VERSION.is_empty());
        assert!(!BUILD_GIT_HASH.is_empty());
        assert!(!BUILD_GIT_FULL.is_empty());
        assert!(BUILD_LABEL.contains(BUILD_VERSION));
        assert!(BUILD_LABEL.contains(BUILD_GIT_HASH));
    }

    #[test]
    fn pose_is_upright_and_round_trips() {
        let up = Pose {
            x: 10.0,
            y: 20.0,
            angle: 0.0,
        };
        // Right on the part is right in the picture, which is -y.
        close(up.to_galvo(Point::new(1.0, 0.0)), Point::new(10.0, 19.0));
        // Down on the part is down in the picture, which is -x.
        close(up.to_galvo(Point::new(0.0, 1.0)), Point::new(9.0, 20.0));
        // A quarter turn clockwise sends the part's right to the picture's down.
        let turned = Pose {
            angle: std::f64::consts::FRAC_PI_2,
            ..up
        };
        close(turned.to_galvo(Point::new(1.0, 0.0)), Point::new(9.0, 20.0));
        let p = Pose {
            x: -3.0,
            y: 7.5,
            angle: 0.7,
        };
        close(
            p.to_face(p.to_galvo(Point::new(12.0, -4.0))),
            Point::new(12.0, -4.0),
        );
    }

    #[test]
    fn homography_goes_through_the_four_points() {
        let from = [(0.0, 0.0), (120.0, 0.0), (120.0, 80.0), (0.0, 80.0)];
        let to = [
            (300.0, 200.0),
            (1500.0, 260.0),
            (1440.0, 1100.0),
            (280.0, 990.0),
        ];
        let points = |p: [(f64, f64); 4]| p.map(|(x, y)| Point::new(x, y));
        let h = homography(points(from), points(to)).unwrap();
        for (a, b) in points(from).into_iter().zip(points(to)) {
            assert!(project(&h, a).distance(b) < 1e-6);
        }
        assert!(homography([Point::default(); 4], points(to)).is_none());
    }

    #[test]
    fn server_messages_round_trip() {
        let bounds = Bounds {
            min: Point::default(),
            max: Point::new(1.0, 2.0),
        };
        let live = |phase| {
            ServerMsg::Live(Box::new(Live {
                phase,
                mode: WorkspaceMode::Studio,
                armed: true,
                door_ignored: false,
                machine: Machine {
                    connected: false,
                    problem: Some("off".into()),
                    simulated: true,
                    door_open: false,
                    pedal_down: false,
                    head_z: Some(173_264),
                    calibrated_z: Some(173_264),
                },
                calibration: Calibration::Done,
                camera_map: CameraMap {
                    h: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
                    k: -0.025,
                    rms_px: 0.25,
                    inliers: 80,
                },
                bed_orientation: BedOrientation {
                    rot_quarters: 1,
                    flip_x: true,
                    flip_y: false,
                },
                picture: (2028, 1520),
                tags: vec![TagSeen {
                    id: 3,
                    corners: [Point::default(); 4],
                    known: true,
                }],
                tracking: Some(Tracking {
                    angle: 0.1,
                    rms_mm: 0.01,
                    tags_used: 2,
                    still_ms: 900,
                    face_to_picture: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                }),
                guidance: Some(Guidance {
                    right: 1.0,
                    down: -2.0,
                    turn: 0.0,
                    fits: true,
                    items: vec![7],
                }),
                views: 2,
                shot: Some(3),
                field: vec![Point::new(1.0, 1.0)],
                framing: false,
                studio_doc_version: 1,
                frames_per_second: 10.0,
            }))
        };
        let info = DesignInfo {
            name: "a".into(),
            width: 3.0,
            height: 4.0,
        };
        let bench = Bench {
            centre: Point::default(),
            angle: 0.0,
            hand: false,
            door_open: false,
            pedal_down: false,
        };
        for msg in [
            live(Phase::Idle),
            live(Phase::Settle {
                reason: "hands".into(),
            }),
            live(Phase::Marking { done: 0.5 }),
            live(Phase::Fault {
                id: 1,
                message: "x".into(),
            }),
            ServerMsg::Job { job: None },
            ServerMsg::Job {
                job: Some(Box::new(Job {
                    design: info,
                    shots: vec![Shot {
                        id: 1,
                        status: ShotStatus::Done,
                        bounds,
                        items: vec![1, 2],
                        graphics: 1,
                        seconds: 2.0,
                    }],
                    tags: TagMap::default(),
                    covered: vec![3],
                })),
            },
            ServerMsg::Designs {
                names: vec!["a".into()],
            },
            ServerMsg::Bench { bench },
            ServerMsg::Notice {
                level: Level::Good,
                text: "y".into(),
            },
            ServerMsg::Document {
                doc: Box::new(Document::new("Demo")),
            },
            ServerMsg::StudioPreview {
                preview: Box::new(ToolpathPreview::default()),
            },
        ] {
            let json = serde_json::to_string(&msg).unwrap();
            assert_eq!(serde_json::from_str::<ServerMsg>(&json).unwrap(), msg);
        }
    }

    #[test]
    fn client_messages_round_trip() {
        for msg in [
            ClientMsg::Load { design: "a".into() },
            ClientMsg::Arm { ignore_door: false },
            ClientMsg::Redo { shot: 2 },
            ClientMsg::LearnTags {
                face_corners: [Point::default(); 4],
                tags: vec![],
            },
            ClientMsg::Calibrate { ignore_door: true },
            ClientMsg::CalibratePointer,
            ClientMsg::SetMode {
                mode: WorkspaceMode::Studio,
            },
            ClientMsg::UpdateDocument {
                doc: Box::new(Document::new("Test")),
            },
            ClientMsg::ArmStudio {
                ignore_door: false,
                ignore_calibration: false,
            },
            ClientMsg::ArmStudio {
                ignore_door: true,
                ignore_calibration: true,
            },
            ClientMsg::Frame {
                polygon: vec![Point::new(-10.0, -10.0), Point::new(10.0, 10.0)],
                polygons: Vec::new(),
            },
            ClientMsg::frame_polygons(vec![
                vec![Point::new(-10.0, -10.0), Point::new(-5.0, -5.0)],
                vec![Point::new(5.0, 5.0), Point::new(10.0, 10.0)],
            ]),
            ClientMsg::SetBedOrientation {
                orientation: BedOrientation {
                    rot_quarters: 3,
                    flip_x: false,
                    flip_y: true,
                },
            },
            ClientMsg::ClearBenchMarks,
        ] {
            let json = serde_json::to_string(&msg).unwrap();
            assert_eq!(serde_json::from_str::<ClientMsg>(&json).unwrap(), msg);
        }
        // Legacy single-polygon payloads without `polygons` still deserialize.
        let legacy = r#"{"type":"Frame","polygon":[{"x":1.0,"y":2.0}]}"#;
        assert_eq!(
            serde_json::from_str::<ClientMsg>(legacy).unwrap(),
            ClientMsg::Frame {
                polygon: vec![Point::new(1.0, 2.0)],
                polygons: Vec::new(),
            }
        );
        // Legacy ArmStudio payloads without `ignore_calibration` default to false.
        let legacy_arm = r#"{"type":"ArmStudio","ignore_door":false}"#;
        assert_eq!(
            serde_json::from_str::<ClientMsg>(legacy_arm).unwrap(),
            ClientMsg::ArmStudio {
                ignore_door: false,
                ignore_calibration: false,
            }
        );
    }

    #[test]
    fn art_round_trips() {
        let art = Art {
            design: "a".into(),
            reference: "M0 0H1Z".into(),
            items: vec![ArtItem {
                kind: ShotKind::Graphic,
                shade: Shade::Dark,
                path: "M0 0H1V1Z".into(),
                even_odd: true,
            }],
        };
        let json = serde_json::to_string(&art).unwrap();
        assert_eq!(serde_json::from_str::<Art>(&json).unwrap(), art);
    }
}
