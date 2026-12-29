//! Every decision about when the laser may run, with no hardware or threads in it.
//!
//! Firing takes consent: a pedal press that starts and ends while everything is ready.
//! The press fixes the shot, the pose and the pieces. Whatever changes before the laser
//! starts takes the consent away again, and it is never kept for later.

use crate::files;
use crate::geometry::{field, guide, in_field, on_field, REACH_MM};
use crate::job::{Job, Saved};
use crate::studio::{self, Compiled, Workspace, WORKSPACE};
use art::Design;
use laser::link::Status;
use laser::records::{Group, Pen, Stroke};
use laser::run::PedalEvent;
use laser::Fault;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use shared::{
    bed_in_field, homography, BedOrientation, Calibration as Calibrated, ClientMsg, Document,
    Guidance, Level, Live, Machine, Phase, Point, RunRecord, TagSeen, Tracking, WorkspaceMode,
    VIEWS_WANTED,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vision::{Activity, Calibration, Cells, Fit};

/// Tags are off by more than this when the camera model or the part is wrong.
const MAX_RMS_MM: f64 = 0.25;
/// A change in apparent size this large means another height, out of focus and misplaced.
const MAX_SCALE_CHANGE: f64 = 0.005;
const MIN_TAGS: u32 = 2;
/// Movement between frames that still counts as lying still.
const STILL_MM: f64 = 0.08;
const STILL_FOR: Duration = Duration::from_millis(800);
/// Frames further apart than this cannot show that nothing moved in between.
const LONGEST_GAP: Duration = Duration::from_millis(600);
/// Movement after the press that stops the laser or keeps it from starting.
const SLIP_MM: f64 = 0.4;
const FRESH: Duration = Duration::from_millis(900);
/// A frame this long after the click shows the part without the operator's hands.
const AFTER_CLICK: Duration = Duration::from_millis(700);
const CHECK_FOR: Duration = Duration::from_secs(3);
const IDLE_AFTER: Duration = Duration::from_secs(20 * 60);
const MAX_ACTIVITY: f64 = 0.15;
const MAX_OBSTRUCTED: f64 = 0.18;
/// The same for the part of the face that the laser can reach, which is a good deal
/// smaller. A finger covers a fifth of it.
const MAX_NEARBY: f64 = 0.15;
/// How much of what is visible the clear view has to cover, to notice a hand anywhere.
const COMPARABLE: f64 = 0.95;
/// Around fresh marks no more than this may look different when they are added to the
/// clear view.
const SPOTLESS: f64 = 0.06;
/// Arming needs a clear view this soon, while the operator's hands are still at the screen.
pub const CLEAR_VIEW_FOR: Duration = Duration::from_millis(1500);
/// How far a frame may lag behind what it shows.
pub const LAG: Duration = Duration::from_millis(300);
/// The first line has to follow the checks this quickly.
const START_WITHIN: Duration = Duration::from_millis(1200);
/// Marking goes on without a good look at the tags for this long at most.
const BLIND_FOR: Duration = Duration::from_millis(700);
/// No new list goes out when the last good frame is older than this.
const OVERDUE: Duration = Duration::from_millis(400);
const DOTS_NEEDED: usize = 70;
/// Dots already marked have to stay within this distance, and this share of them has to be
/// found there. Watched from this many dots on.
const SHIFT_PX: f64 = 1.5;
const DOTS_KEPT: f64 = 0.8;
/// How far they may have moved or turned together, at the corners of the field. A tenth of a
/// millimetre.
const DRIFT_PX: f64 = 0.5;
const FIRST_DOTS: usize = 4;
const DOT_PITCH_MM: f64 = 8.0;
const MEASURE_FOR: Duration = Duration::from_secs(12);
const MOST_VIEWS: usize = 14;
/// Tag corners that move less than this between frames are sharp enough to measure.
const VIEW_STILL_PX: f64 = 0.5;
/// The part may drift this far while the operator places the face corners.
const LEARN_STILL_PX: f64 = 1.5;
/// Longest outline the browser may have the pointer trace.
const MOST_CORNERS: usize = 1000;
const DOT_RADIUS: f64 = 0.8;
const PITCH_MM: f64 = 0.1;
const DOT_PEN: Pen = Pen {
    speed_mm_s: 600.0,
    khz: 25.0,
    q_us: 20.0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Shots,
    Calibrate,
    Studio,
}

/// What the operator agreed to by pressing the pedal.
#[derive(Debug, Clone)]
struct Consent {
    /// Only for shots. Nothing else follows a part.
    fit: Option<Fit>,
    items: Vec<usize>,
    /// The very toolpath, when it comes from the Studio.
    studio: Option<Arc<Compiled>>,
    axis: i64,
}

#[derive(Debug, Clone)]
enum Run {
    None,
    /// The pedal is down.
    Pressed(Consent),
    Checking {
        clicked: Instant,
        consent: Consent,
    },
    Marking {
        since: Instant,
        done: f32,
        /// When the first line has to be on its way. Nothing once it is.
        due: Option<Instant>,
        /// Every line to come, on the watched area as [`Cells`] wants them.
        lines: Arc<Vec<(Point, Point)>>,
        /// How many of them are in [`Engine::marks`].
        begun: usize,
        /// Bad frames in a row.
        slips: u8,
        /// The last good look at the part.
        seen: Instant,
        /// Whether the newest frame was one.
        fine: bool,
        /// True only while executing a commanded dark Z-axis step between cut passes.
        z_moving: bool,
        consent: Consent,
    },
    /// Looking for the calibration dots just marked.
    Measuring {
        since: Instant,
    },
    /// Stepping the eye-safe red pilot pointer across the field (zero UV firing).
    CalibratingPointer {
        done: f32,
        found: usize,
        total: usize,
    },
}

/// What one video frame showed.
#[derive(Debug, Clone)]
pub struct Sight {
    pub at: Instant,
    /// The [`Engine::epoch`] whose camera model and tags were used.
    pub epoch: u64,
    pub picture: (u32, u32),
    pub tags: Vec<TagSeen>,
    pub fit: Option<Fit>,
    /// Missing when there is no clear view to compare with.
    pub activity: Option<Activity>,
    /// This frame became the clear view.
    pub is_reference: bool,
}

/// A look at the calibration grid while it is being marked.
#[derive(Debug, Clone)]
struct Glimpse {
    at: Instant,
    /// Dots sent to the laser by then.
    dots: usize,
    blobs: Vec<Point>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Camera {
    pub map: Calibration,
    /// Galvo units per face millimetre at the calibrated height, from the first part.
    pub scale: Option<f64>,
    /// Laser positions of the calibration dots and where they appeared.
    pub grid: Vec<(Point, Point)>,
    /// Head height in motor counts when this calibration was captured.
    #[serde(default)]
    pub axis: Option<i64>,
}

/// Everything the laser needs for one shot.
#[derive(Debug, Clone, PartialEq)]
pub struct Firing {
    pub name: String,
    pub groups: Vec<Group>,
    /// From the Studio, with its lists already built. Then there are no groups.
    pub studio: Option<Arc<Compiled>>,
    /// Item and the number of strokes finished when it is complete, in order.
    pub ends: Vec<(usize, usize)>,
    pub ignore_door: bool,
}

/// What the clear view that later frames are compared with is missing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Wanted {
    /// The operator has just armed with nothing in the way, at this time. Frames reach us
    /// late, so the first ones after it do not count, and it does not last long either.
    Now(Instant),
    /// The marks of a shot that ended then. Everything around them must look as before.
    Marks(Instant),
}

pub enum Task {
    /// Only watch the inputs.
    Rest,
    /// Trace one or more closed outlines with the red pointer.
    Point(Vec<Vec<Point>>),
    /// Step the safe red pilot pointer across the field and locate it in camera frames.
    CalibratePointer,
    /// Pointer off, waiting for checks.
    Check,
    /// The operator says the machine has been inspected after this fault.
    Settle(u32),
}

pub struct Engine {
    data: PathBuf,
    pub machine: Machine,
    /// Head height in motor counts.
    axis: i64,
    pub camera: Option<Camera>,
    pub job: Option<Job>,
    workspace: WorkspaceMode,
    orientation: BedOrientation,
    doc: Arc<Document>,
    /// Made from the document, though maybe from an older version of it.
    compiled: Option<Arc<Compiled>>,
    /// What the red pointer traces on request, in laser millimetres. Only while disarmed.
    framing: Option<Vec<Vec<Point>>>,
    mode: Mode,
    run: Run,
    ignore_door: bool,
    touched: Instant,
    sight: Option<Sight>,
    placement: Option<Guidance>,
    still_since: Option<(Instant, Fit)>,
    /// The tags seen from different places, which pin down the lens outside the laser field.
    views: Vec<Vec<TagSeen>>,
    /// The calibration dots while they were being marked.
    glimpses: Vec<Glimpse>,
    fps: f32,
    fault: Option<(u32, String)>,
    /// Number of the last fault. Starts from the clock, so that an answer to a fault from
    /// before a restart fits none after it.
    faults: u32,
    /// The saved job on disk is not the one in memory.
    orphan: bool,
    /// The fault the operator says has been looked into.
    inspected: Option<u32>,
    /// The pedal has been seen up since everything became ready.
    rested: bool,
    /// Who wants the laser stopped. Kept until the run or the checks have ended.
    stop: Option<String>,
    want_reference: Option<Wanted>,
    /// Lines marked since the clear view.
    marks: Option<Cells>,
    /// Changes when frames analysed under the old settings no longer count.
    epoch: u64,
    notices: Vec<(Level, String)>,
    /// Finished Studio runs that are not in the history yet.
    runs: Vec<RunRecord>,
    job_version: u64,
}

fn displacement(a: &Fit, b: &Fit) -> f64 {
    let r = REACH_MM;
    [(0.0, 0.0), (r, r), (-r, r), (r, -r), (-r, -r)]
        .iter()
        .map(|&(x, y)| {
            let g = Point::new(x, y);
            b.to_galvo(a.to_face(g)).distance(g)
        })
        .fold(0.0, f64::max)
}

fn dots() -> Vec<Stroke> {
    let rows = (DOT_RADIUS / PITCH_MM) as i32;
    vision::grid()
        .flat_map(|c| {
            (-rows..=rows).filter_map(move |i| {
                let u = f64::from(i) * PITCH_MM;
                let half = (DOT_RADIUS * DOT_RADIUS - u * u).max(0.0).sqrt();
                (half > 0.04).then(|| Stroke {
                    from: Point::new(c.x + u, c.y + half),
                    to: Point::new(c.x + u, c.y - half),
                })
            })
        })
        .collect()
}

fn seconds_now() -> u32 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(1, |t| t.as_secs() as u32)
}

/// Whether nothing is in the way, nothing moves, and the last clear view covers all that
/// can be seen now.
fn undisturbed(a: Activity) -> bool {
    a.valid
        && a.obstructed <= MAX_OBSTRUCTED
        && a.nearby <= MAX_NEARBY
        && a.activity <= MAX_ACTIVITY
        && a.nearby_overlap >= COMPARABLE
        && a.reference_overlap >= COMPARABLE * a.visible_fraction
}

pub fn spotless(a: Activity) -> bool {
    undisturbed(a) && a.obstructed <= SPOTLESS
}

/// Whether both frames show the same tags in the same places.
fn same_places(a: &[TagSeen], b: &[TagSeen], within: f64) -> bool {
    a.len() == b.len()
        && a.iter().all(|t| {
            b.iter().any(|u| {
                let mut moved = t.corners.iter().zip(u.corners);
                u.id == t.id && moved.all(|(p, q)| p.distance(q) <= within)
            })
        })
}

/// The furthest any of `places` goes in the shift and turn that fit these pairs best.
fn drift(pairs: &[(Point, Point)], places: [Point; 4]) -> f64 {
    let n = pairs.len().max(1) as f64;
    let mean = |of: fn(&(Point, Point)) -> Point| {
        let sum = pairs
            .iter()
            .map(of)
            .fold(Point::default(), |s, p| Point::new(s.x + p.x, s.y + p.y));
        Point::new(sum.x / n, sum.y / n)
    };
    let (from, to) = (mean(|p| p.0), mean(|p| p.1));
    let (mut dot, mut cross) = (0.0, 0.0);
    for (a, b) in pairs {
        let (ax, ay, bx, by) = (a.x - from.x, a.y - from.y, b.x - to.x, b.y - to.y);
        dot += ax * bx + ay * by;
        cross += ax * by - ay * bx;
    }
    let (sin, cos) = cross.atan2(dot).sin_cos();
    let gone = |p: Point| {
        let (x, y) = (p.x - from.x, p.y - from.y);
        p.distance(Point::new(
            to.x + cos * x - sin * y,
            to.y + sin * x + cos * y,
        ))
    };
    places.map(gone).into_iter().fold(0.0, f64::max)
}

impl Engine {
    /// `data` holds the camera calibration and the job in progress.
    pub fn new(data: PathBuf, simulated: bool, now: Instant) -> Self {
        Self {
            data,
            machine: Machine {
                connected: false,
                problem: None,
                simulated,
                door_open: false,
                pedal_down: false,
                head_z: None,
                calibrated_z: None,
            },
            axis: 0,
            camera: None,
            job: None,
            workspace: WorkspaceMode::default(),
            orientation: BedOrientation::default(),
            doc: Arc::default(),
            compiled: None,
            framing: None,
            mode: Mode::Off,
            run: Run::None,
            ignore_door: false,
            touched: now,
            sight: None,
            placement: None,
            still_since: None,
            views: Vec::new(),
            glimpses: Vec::new(),
            fps: 0.0,
            fault: None,
            faults: seconds_now(),
            orphan: false,
            inspected: None,
            rested: false,
            stop: None,
            want_reference: None,
            marks: None,
            epoch: 0,
            notices: Vec::new(),
            runs: Vec::new(),
            job_version: 0,
        }
    }

    fn save(&mut self, name: &str, value: &impl Serialize) -> bool {
        let written = serde_json::to_vec(value)
            .map_err(std::io::Error::from)
            .and_then(|text| files::replace(&self.data, name, &text));
        if let Err(e) = &written {
            self.notify(Level::Danger, format!("Could not save {name}: {e}"));
        }
        written.is_ok()
    }

    fn save_job(&mut self) -> bool {
        self.job_version += 1;
        self.look_again();
        match self.job.as_ref().map(|j| j.saved.clone()) {
            Some(saved) => self.save("job.json", &saved),
            None => true,
        }
    }

    /// Takes up the Studio document where it was left.
    fn restore_workspace(&mut self) {
        let saved = self
            .read::<Workspace<Document>>(WORKSPACE)
            .map_err(|e| e.to_string())
            .and_then(|w| w.map_or(Ok(None), |w| studio::sound(&w.doc).map(|()| Some(w))));
        match saved {
            Ok(Some(saved)) => {
                self.workspace = saved.mode;
                self.orientation = saved.orientation.normalized();
                self.doc = Arc::new(saved.doc);
            }
            Ok(None) => {}
            Err(e) => {
                // Out of the way of the next save, but never deleted.
                let aside = format!("workspace-{}.json", seconds_now());
                let moved = std::fs::rename(self.data.join(WORKSPACE), self.data.join(&aside));
                let where_to = moved.map_or("It could not be put aside.".into(), |()| {
                    format!("It is kept in {aside}.")
                });
                self.notify(
                    Level::Danger,
                    format!("The saved workspace cannot be used: {e} {where_to}"),
                );
            }
        }
    }

    /// Restores the workspace and the camera calibration, and returns the job to resume.
    pub fn restore(&mut self) -> Option<Saved> {
        self.restore_workspace();
        self.camera = self.read("camera.json").unwrap_or_else(|e| {
            self.notify(
                Level::Warning,
                format!("The camera calibration cannot be read: {e}"),
            );
            None
        });
        self.read("job.json").unwrap_or_else(|e| {
            self.orphaned(&format!("The saved job cannot be read: {e}."));
            None
        })
    }

    /// There is a saved job that cannot go on. It stays where it is until a person has
    /// looked at the part, and then it is put aside, never deleted.
    pub fn orphaned(&mut self, why: &str) {
        self.orphan = true;
        self.fail(format!(
            "{why} Check which pieces are marked on the part before using it again."
        ));
    }

    fn read<T: DeserializeOwned>(&self, name: &str) -> std::io::Result<Option<T>> {
        match std::fs::read(self.data.join(name)) {
            Ok(text) => Ok(Some(serde_json::from_slice(&text)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn resume(&mut self, design: Design, saved: Saved) {
        let name = design.name.clone();
        self.job = Job::resume(design, saved);
        let Some(job) = &self.job else {
            return self.orphaned(&format!("{name} has changed since its job was saved."));
        };
        if job.was_cut_short() {
            self.notify(
                Level::Danger,
                "The last shot did not finish. Its pieces are set aside as interrupted.".into(),
            );
        }
        self.save_job();
    }

    pub fn load(&mut self, design: Design) {
        if self.occupied() {
            return self.notify(Level::Warning, "Wait for the laser to finish.".into());
        }
        if self.fault.is_some() {
            return self.notify(Level::Warning, "Inspect the machine first.".into());
        }
        if self.half_marked() {
            return self.notify(
                Level::Warning,
                "This part is half marked. Put its job away first.".into(),
            );
        }
        self.disarm();
        self.job = Some(Job::new(design));
        self.look_afresh();
        self.save_job();
    }

    pub fn notify(&mut self, level: Level, text: String) {
        self.notices.push((level, text));
    }

    pub fn take_notices(&mut self) -> Vec<(Level, String)> {
        std::mem::take(&mut self.notices)
    }

    pub fn take_runs(&mut self) -> Vec<RunRecord> {
        std::mem::take(&mut self.runs)
    }

    /// Changes whenever the shots or tags do.
    pub fn job_version(&self) -> u64 {
        self.job_version
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn wants_reference(&self) -> Option<Wanted> {
        self.want_reference
    }

    pub fn marks(&self) -> Option<Cells> {
        self.marks.clone()
    }

    /// Whether the field itself is watched for hands, because there is no part to follow.
    pub fn watches_field(&self) -> bool {
        matches!(self.mode, Mode::Calibrate | Mode::Studio)
    }

    pub fn workspace(&self) -> WorkspaceMode {
        self.workspace
    }

    pub fn orientation(&self) -> BedOrientation {
        self.orientation
    }

    /// The current document. It is a new allocation whenever browsers should hear about it.
    pub fn doc(&self) -> Arc<Document> {
        self.doc.clone()
    }

    pub fn latest_compiled(&self) -> Option<Arc<Compiled>> {
        self.compiled.clone()
    }

    /// The document and bed orientation, while there is no toolpath for them yet.
    pub fn uncompiled(&self) -> Option<(Arc<Document>, BedOrientation)> {
        let stale = self.current().is_none();
        stale.then(|| (self.doc(), self.orientation))
    }

    /// The toolpath of exactly the current document and bed orientation.
    fn current(&self) -> Option<&Arc<Compiled>> {
        let current =
            |c: &&Arc<Compiled>| c.version == self.doc.version && c.orientation == self.orientation;
        self.compiled.as_ref().filter(current)
    }

    /// A toolpath is ready. If the document or orientation changed meanwhile, it is of no use.
    pub fn compiled(&mut self, compiled: Arc<Compiled>) {
        if compiled.version == self.doc.version && compiled.orientation == self.orientation {
            self.compiled = Some(compiled);
        }
    }

    /// Replaces the document. Whatever was armed, or agreed to but not begun, is off.
    pub fn update(&mut self, mut doc: Document, now: Instant) -> Result<Arc<Document>, String> {
        self.touched = now;
        let refused = if matches!(self.run, Run::Marking { .. } | Run::Measuring { .. }) {
            Some("Not changed. Wait for the laser to finish.".into())
        } else {
            studio::sound(&doc).err()
        };
        if let Some(reason) = refused {
            // Browsers get the real one back.
            self.doc = Arc::new(Document::clone(&self.doc));
            return Err(reason);
        }
        if self.busy() {
            self.cancel("a change to the document");
        } else {
            if self.mode != Mode::Off {
                self.notify(
                    Level::Warning,
                    "Disarmed, because the document changed.".into(),
                );
            }
            self.disarm();
        }
        // Browsers count on by themselves. Their number is good unless it was used before.
        let next = self.doc.version + 1;
        doc.version = doc.version.clamp(next, next + 1000);
        let ids = doc.objects.iter().map(|o| o.id);
        let highest = ids.chain(doc.color_rules.iter().map(|r| r.id)).max();
        doc.next_id = highest.map_or(1, |id| id + 1).max(doc.next_id);
        self.doc = Arc::new(doc);
        Ok(self.doc())
    }

    fn show(&mut self, workspace: WorkspaceMode) {
        if self.busy() {
            self.cancel("a change of mode");
        }
        if self.calibrating_pointer() {
            self.disarm();
        }
        if self.occupied() {
            return self.notify(Level::Warning, "Wait for the laser to finish.".into());
        }
        self.disarm();
        if self.workspace != workspace {
            self.workspace = workspace;
            self.look_afresh();
        }
    }

    pub fn busy(&self) -> bool {
        matches!(self.run, Run::Checking { .. } | Run::Marking { .. })
    }

    /// Busy, looking for calibration dots, or running zero-mark red-pointer calibration.
    fn occupied(&self) -> bool {
        self.busy() || self.measuring() || self.calibrating_pointer()
    }

    /// Forgets everything seen so far, because the camera model or the part changed.
    fn look_afresh(&mut self) {
        self.epoch += 1;
        self.sight = None;
        self.placement = None;
        self.still_since = None;
        self.views.clear();
    }

    fn disarm(&mut self) {
        self.mode = Mode::Off;
        self.run = Run::None;
        self.rested = false;
        self.stop = None;
        self.ignore_door = false;
        self.want_reference = None;
        self.marks = None;
        self.framing = None;
    }

    /// Takes back a press that has not reached the laser. The pedal has to come up and go
    /// down again, whatever is ready next.
    fn forget_press(&mut self) {
        self.run = Run::None;
        self.rested = false;
    }

    fn arm(&mut self, mode: Mode, ignore_door: bool, now: Instant) {
        self.disarm();
        if self.fault.is_some() {
            return self.notify(Level::Warning, "Inspect the machine first.".into());
        }
        self.mode = mode;
        self.glimpses.clear();
        self.ignore_door = ignore_door;
        self.want_reference = Some(Wanted::Now(now));
        self.epoch += 1;
        self.sight = None;
        if ignore_door {
            self.notify(
                Level::Warning,
                "The door switch is ignored. Nothing automatic will stop the beam if someone \
                 reaches in. 355 nm eyewear on, everyone."
                    .into(),
            );
        }
    }

    /// Loading a design needs the disk, so the caller does that part.
    pub fn handle(&mut self, msg: ClientMsg, now: Instant) {
        self.touched = now;
        match msg {
            ClientMsg::Load { .. } | ClientMsg::Bench { .. } | ClientMsg::ClearBenchMarks => return,
            ClientMsg::Stop | ClientMsg::Disarm => {
                if self.busy() {
                    self.cancel("the stop button");
                } else {
                    self.disarm();
                }
                return;
            }
            ClientMsg::Inspected { fault } => {
                self.inspected = Some(fault);
                return;
            }
            ClientMsg::UpdateDocument { doc } => {
                if let Err(reason) = self.update(*doc, now) {
                    self.notify(Level::Warning, reason);
                }
                return;
            }
            ClientMsg::SetMode { mode } => return self.show(mode),
            _ => {}
        }
        if self.occupied() {
            return self.notify(Level::Warning, "Wait for the laser to finish.".into());
        }
        if self.fault.is_some() {
            return self.notify(Level::Warning, "Inspect the machine first.".into());
        }
        // Nothing agreed to before this message counts after it.
        self.forget_press();
        if self.mode == Mode::Calibrate {
            self.disarm();
        }
        match msg {
            ClientMsg::Close => {
                self.disarm();
                self.job = None;
                self.look_afresh();
                self.job_version += 1;
                let _ = std::fs::remove_file(self.data.join("job.json"));
            }
            ClientMsg::Arm { ignore_door } => {
                self.disarm();
                match self.cannot_arm(now) {
                    Some(reason) => self.notify(Level::Warning, reason.into()),
                    None => self.arm(Mode::Shots, ignore_door, now),
                }
            }
            ClientMsg::ArmStudio {
                ignore_door,
                ignore_calibration,
            } => {
                self.disarm();
                match self.cannot_arm_studio(ignore_door, ignore_calibration, now) {
                    Some(reason) => self.notify(Level::Warning, reason),
                    None => {
                        self.arm(Mode::Studio, ignore_door, now);
                        if ignore_calibration && self.camera.is_none() {
                            self.notify(
                                Level::Warning,
                                "Camera calibration bypassed. Align the workpiece with the red pointer frame before pressing the pedal."
                                    .into(),
                            );
                        }
                    }
                }
            }
            ClientMsg::Frame { polygon, polygons } => {
                let outlines: Vec<Vec<Point>> = if !polygons.is_empty() {
                    polygons
                } else if !polygon.is_empty() {
                    vec![polygon]
                } else {
                    Vec::new()
                };
                if outlines.is_empty() {
                    self.framing = None;
                } else {
                    self.disarm();
                    let corners: usize = outlines.iter().map(Vec::len).sum();
                    if !self.machine.connected {
                        self.notify(Level::Warning, "The laser is not connected.".into());
                    } else if corners > MOST_CORNERS
                        || outlines
                            .iter()
                            .any(|o| o.is_empty() || !o.iter().all(|&p| bed_in_field(p)))
                    {
                        self.notify(
                            Level::Warning,
                            "The pointer cannot trace that. Keep it inside the laser field.".into(),
                        );
                    } else {
                        let orient = self.orientation;
                        self.framing = Some(
                            outlines
                                .into_iter()
                                .map(|poly| {
                                    poly.into_iter().map(|p| orient.bed_to_galvo(p)).collect()
                                })
                                .collect(),
                        );
                    }
                }
            }
            ClientMsg::SetBedOrientation { orientation } => {
                let next = orientation.normalized();
                if self.occupied() {
                    self.notify(Level::Warning, "Wait for the laser to finish.".into());
                } else if next != self.orientation {
                    if self.busy() {
                        self.cancel("a change to the camera orientation");
                    } else {
                        if self.mode != Mode::Off {
                            self.notify(
                                Level::Warning,
                                "Disarmed, because the camera orientation changed.".into(),
                            );
                        }
                        self.disarm();
                    }
                    self.framing = None;
                    self.orientation = next;
                    self.compiled = None;
                }
            }
            ClientMsg::Calibrate { ignore_door } => {
                self.disarm();
                if self.half_marked() {
                    self.notify(
                        Level::Warning,
                        "This part is half marked. A new calibration would shift the rest, so \
                         finish it or put its job away first."
                            .into(),
                    );
                } else {
                    self.arm(Mode::Calibrate, ignore_door, now);
                }
            }
            ClientMsg::CalibratePointer => {
                self.disarm();
                if self.half_marked() {
                    self.notify(
                        Level::Warning,
                        "This part is half marked. A new calibration would shift the rest, so \
                         finish it or put its job away first."
                            .into(),
                    );
                } else if !self.machine.connected {
                    self.notify(Level::Warning, "The laser is not connected.".into());
                } else if self.fresh(now).is_none() {
                    self.notify(Level::Warning, "No picture from the camera.".into());
                } else {
                    self.run = Run::CalibratingPointer {
                        done: 0.0,
                        found: 0,
                        total: 25,
                    };
                    self.notify(
                        Level::Info,
                        "Calibrating camera with red pointer (UV laser off). Keep the bed still for ~7 seconds."
                            .into(),
                    );
                }
            }
            ClientMsg::LearnTags { face_corners, tags } => self.learn(face_corners, &tags, now),
            ClientMsg::Select { shot } => {
                if let Some(j) = &mut self.job {
                    j.select(shot);
                }
                self.look_again();
            }
            ClientMsg::Skip { shot } => {
                if let Some(j) = &mut self.job {
                    j.skip(shot);
                }
                self.save_job();
            }
            ClientMsg::Redo { shot } => {
                if let Some(j) = &mut self.job {
                    j.redo(shot);
                }
                self.save_job();
            }
            ClientMsg::Load { .. }
            | ClientMsg::Bench { .. }
            | ClientMsg::Stop
            | ClientMsg::Disarm
            | ClientMsg::Inspected { .. }
            | ClientMsg::SetMode { .. }
            | ClientMsg::UpdateDocument { .. }
            | ClientMsg::ClearBenchMarks => {}
        }
    }

    fn half_marked(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|j| j.begun() && !j.finished())
    }

    /// Arming takes the picture that hands are later noticed against, so the part has to
    /// lie there already.
    fn cannot_arm(&self, now: Instant) -> Option<&'static str> {
        let job = self.job.as_ref();
        if self.workspace != WorkspaceMode::Shots {
            Some("Switch to the shots first.")
        } else if self.camera.is_none() {
            Some("Calibrate the camera first.")
        } else if job.is_none() {
            Some("Choose a design first.")
        } else if job.is_some_and(|j| j.saved.tags.tags.is_empty()) {
            Some("Show me where the face is first, so I can learn the tags.")
        } else if self.fresh(now).is_none_or(|s| s.fit.is_none()) {
            Some("Put the part in view, take your hands away, then arm.")
        } else {
            None
        }
    }

    pub(crate) fn cannot_arm_studio(
        &self,
        ignore_door: bool,
        ignore_calibration: bool,
        now: Instant,
    ) -> Option<String> {
        let reason = if self.workspace != WorkspaceMode::Studio {
            "Switch to the Studio first."
        } else if self.camera.is_none() && !ignore_calibration {
            "Calibrate the camera first."
        } else if !self.machine.connected {
            "The laser is not connected."
        } else if self.machine.door_open && !ignore_door {
            "Close the door first."
        } else if self.fresh(now).is_none() {
            "No picture from the camera."
        } else if let Some(compiled) = self.current() {
            return compiled.refusal();
        } else {
            "Still working out the toolpath. Try again in a moment."
        };
        Some(reason.into())
    }

    /// Ends the checks or the marking as soon as possible. The first reason counts.
    fn cancel(&mut self, by: &str) {
        self.stop.get_or_insert_with(|| by.into());
    }

    /// `shown` is what the operator was looking at while placing the corners.
    fn learn(&mut self, corners: [Point; 4], shown: &[TagSeen], now: Instant) {
        let seen = self.fresh(now).map(|s| s.tags.clone());
        let (Some(camera), Some(job), Some(seen)) = (&self.camera, &self.job, seen) else {
            return self.notify(
                Level::Warning,
                "This needs a calibrated camera, a design and a live picture.".into(),
            );
        };
        if job.begun() && !job.saved.tags.tags.is_empty() {
            return self.notify(
                Level::Warning,
                "Marking has begun. New tag positions would shift the rest of the artwork.".into(),
            );
        }
        if !same_places(shown, &seen, LEARN_STILL_PX) {
            return self.notify(
                Level::Warning,
                "The part moved, or a tag was hidden. Check the corners and try again.".into(),
            );
        }
        let enough = self.views.len() >= VIEWS_WANTED as usize;
        let refined = enough
            .then(|| Calibration::refine(&camera.grid, &self.views))
            .flatten();
        let measured = refined.is_some();
        let map = refined.unwrap_or_else(|| camera.map.clone());
        let (w, h) = (job.design.width, job.design.height);
        let learned = vision::learn(&seen, corners, &map, w, h)
            .and_then(|tags| Some((vision::track(&seen, &tags, &map)?, tags)));
        let Some((fit, tags)) = learned else {
            return self.notify(
                Level::Warning,
                "Those corners do not match the design, or no tags are visible.".into(),
            );
        };
        if tags.tags.len() < MIN_TAGS as usize {
            return self.notify(
                Level::Warning,
                "Only one tag is visible. Add at least one more, far from the first.".into(),
            );
        }
        let expected = camera.scale.filter(|_| !measured);
        if expected.is_some_and(|s| (fit.scale / s - 1.0).abs() > MAX_SCALE_CHANGE) {
            return self.notify(
                Level::Warning,
                "The part is not at the calibrated height, or the corners are off.".into(),
            );
        }
        let camera = Camera {
            map,
            scale: Some(expected.unwrap_or(fit.scale)),
            grid: camera.grid.clone(),
            axis: camera.axis,
        };
        if !self.save("camera.json", &camera) {
            return;
        }
        self.camera = Some(camera);
        let count = tags.tags.len();
        if let Some(job) = &mut self.job {
            job.learned(tags);
        }
        self.look_afresh();
        self.save_job();
        self.notify(
            Level::Good,
            format!(
                "Learned {count} tags{}.",
                if measured {
                    " and measured the lens"
                } else {
                    ""
                }
            ),
        );
        let covered = self.job.as_ref().map_or(0, |j| j.describe().covered.len());
        if covered > 0 {
            self.notify(
                Level::Warning,
                format!("Tags cover {covered} pieces of the artwork. They will be left out."),
            );
        }
    }

    pub fn saw(&mut self, sight: Sight, fps: f32, now: Instant) {
        self.fps = fps;
        if sight.epoch != self.epoch {
            return;
        }
        if sight.is_reference {
            self.want_reference = None;
            self.marks = None;
        } else if matches!(self.want_reference, Some(Wanted::Now(armed)) if sight.at > armed + CLEAR_VIEW_FOR)
        {
            self.disarm();
            self.notify(
                Level::Warning,
                "Disarmed, because the part was not in full view. Put it in view, take your \
                 hands away, then arm."
                    .into(),
            );
        }
        let gap = self
            .sight
            .as_ref()
            .is_none_or(|s| sight.at.duration_since(s.at) > LONGEST_GAP);
        match (sight.fit, self.still_since) {
            (Some(new), Some((_, old))) if !gap && displacement(&old, &new) <= STILL_MM => {}
            (Some(new), _) => self.still_since = Some((sight.at, new)),
            (None, _) => self.still_since = None,
        }
        if let Some(consent) = self.unlit() {
            let moved = consent
                .fit
                .zip(sight.fit)
                .is_some_and(|(agreed, now)| displacement(&agreed, &now) > SLIP_MM);
            let lost = self.mode == Mode::Shots && self.misplaced(&sight).is_some();
            if moved || lost {
                self.cancel("the part moving");
            } else if !sight.activity.is_some_and(undisturbed) {
                self.cancel("something moving in the picture");
            }
        }
        self.guard_marking(&sight);
        self.keep_view(&sight.tags);
        self.sight = Some(sight);
        self.look_again();
        self.drop_stale_press(now);
    }

    /// What was agreed to, from the click until the first light is on its way. A single
    /// frame that shows anything wrong calls it off until then.
    fn unlit(&self) -> Option<&Consent> {
        match &self.run {
            Run::Checking { consent, .. } => Some(consent),
            Run::Marking {
                consent,
                due: Some(_),
                ..
            } => Some(consent),
            _ => None,
        }
    }

    /// Stops the laser when the picture shows the part slipping.
    /// Brightness-based intrusion detection is intentionally disabled while the UV beam is
    /// firing because UV ablation/fluorescence illuminates the entire camera frame.
    fn guard_marking(&mut self, sight: &Sight) {
        let placed = self.watches_field() || self.misplaced(sight).is_none();
        let Run::Marking {
            slips,
            seen,
            fine,
            consent,
            ..
        } = &mut self.run
        else {
            return;
        };
        let good = |f: &Fit| f.tags_used >= MIN_TAGS && f.rms_mm <= MAX_RMS_MM;
        let fit = sight.fit.filter(good);
        if let Some((start, fit)) = consent.fit.zip(fit) {
            let slipped = displacement(&start, &fit) > SLIP_MM;
            *slips = if slipped { *slips + 1 } else { 0 };
        }
        *fine = placed && *slips == 0;
        if *fine {
            *seen = sight.at;
        }
        if *slips >= 2 {
            self.cancel("the part moving");
        }
    }

    /// Collects sharp views of the tags from different places, until the tags are learned.
    fn keep_view(&mut self, tags: &[TagSeen]) {
        let unlearned = |j: &Job| j.saved.tags.tags.is_empty();
        let wanted = self.camera.is_some()
            && matches!(self.mode, Mode::Off)
            && self.views.len() < MOST_VIEWS
            && self.job.as_ref().is_some_and(unlearned);
        let resting = tags.len() >= MIN_TAGS as usize
            && self
                .sight
                .as_ref()
                .is_some_and(|before| same_places(tags, &before.tags, VIEW_STILL_PX));
        if wanted && resting && Calibration::adds_view(&self.views, tags) {
            self.views.push(tags.to_vec());
        }
    }

    /// True while the calibration dots are being looked for.
    pub fn measuring(&self) -> bool {
        matches!(self.run, Run::Measuring { .. })
    }

    /// True while zero-mark red-pointer camera calibration is running.
    pub fn calibrating_pointer(&self) -> bool {
        matches!(self.run, Run::CalibratingPointer { .. })
    }

    /// Updates live progress while stepping the red pointer across the calibration grid.
    pub fn pointer_cal_progress(&mut self, done: f32, found: usize, total: usize) {
        if let Run::CalibratingPointer {
            done: d,
            found: f,
            total: t,
        } = &mut self.run
        {
            *d = done.clamp(0.0, 1.0);
            *f = found;
            *t = total;
        }
    }

    /// Completes red-pointer calibration from `(galvo_mm, picture_px)` pairs collected with UV off.
    pub fn pointer_calibrated(
        &mut self,
        pairs: Vec<(Point, Point)>,
        axis: Option<i64>,
        now: Instant,
    ) {
        if !self.calibrating_pointer() {
            return;
        }
        self.touched = now;
        self.disarm();
        let found = pairs.len();
        let Some(map) = Calibration::fit_pointer(&pairs) else {
            self.notify(
                Level::Warning,
                format!(
                    "Red-pointer calibration could not fit the camera ({found} of 25 dots seen). \
                     Place a matte light sheet or workpiece on the bed, keep hands clear, and try again."
                ),
            );
            return;
        };
        let rms = map.rms_px;
        let inliers = map.inliers;
        let camera = Camera {
            map,
            scale: None,
            grid: pairs,
            axis: axis.or(Some(self.axis)),
        };
        if !self.save("camera.json", &camera) {
            return;
        }
        self.camera = Some(camera);
        // Learned tag positions came through the old calibration.
        if let Some(job) = &mut self.job {
            job.learned(Default::default());
        }
        self.look_afresh();
        self.save_job();
        let next = match self.workspace {
            WorkspaceMode::Shots => " Learn the tags next.",
            WorkspaceMode::Studio => "",
        };
        self.notify(
            Level::Good,
            format!(
                "Camera calibrated with red pointer ({inliers} dots, {rms:.2} px error, zero UV fired).{next}"
            ),
        );
    }

    /// True while the calibration dots are being marked.
    pub fn marking_dots(&self) -> bool {
        self.mode == Mode::Calibrate && matches!(self.run, Run::Marking { .. })
    }

    /// Anything like a dot in a frame taken at `at`, while the dots are being marked.
    pub fn glimpsed(&mut self, blobs: Vec<Point>, at: Instant) {
        let Run::Marking { lines, begun, .. } = &self.run else {
            return;
        };
        let dots = begun * vision::grid().count() / lines.len().max(1);
        self.glimpses.push(Glimpse { at, dots, blobs });
    }

    /// Whether the scrap stayed where it was, from the first dot to the picture this map was
    /// made from. The finished grid alone does not show a shift.
    fn stayed(&self, map: &Calibration) -> bool {
        let grid: Vec<Point> = vision::grid().collect();
        // A shift by a whole pitch puts most dots where others were. The dots are marked in
        // this order, so every picture has the best match without any shift.
        let pitches = [-DOT_PITCH_MM, 0.0, DOT_PITCH_MM];
        let shifts: Vec<Point> = pitches
            .iter()
            .flat_map(|&x| pitches.map(|y| Point::new(x, y)))
            .filter(|s| *s != Point::default())
            .collect();
        let (mut unshifted, mut shifted) = (0u32, vec![0u32; shifts.len()]);
        let mut matches = Vec::new();
        let (mut halfway, mut misses) = (false, 0);
        for seen in &self.glimpses {
            // The dots that were finished before this picture was taken.
            let before = |g: &&Glimpse| g.at + LAG <= seen.at;
            let expected = self.glimpses.iter().rfind(before).map_or(0, |g| g.dots);
            if expected < FIRST_DOTS {
                continue;
            }
            let found = |by: Point| {
                let there = |g: &&Point| {
                    let p = map.to_picture(Point::new(g.x + by.x, g.y + by.y));
                    seen.blobs.iter().any(|b| b.distance(p) < SHIFT_PX)
                };
                grid[..expected.min(grid.len())]
                    .iter()
                    .filter(there)
                    .count() as u32
            };
            for (sum, by) in shifted.iter_mut().zip(&shifts) {
                *sum += found(*by);
            }
            for g in &grid[..expected.min(grid.len())] {
                let p = map.to_picture(*g);
                let blob = seen.blobs.iter().find(|b| b.distance(p) < SHIFT_PX);
                matches.extend(blob.map(|b| (p, *b)));
            }
            let found = found(Point::default());
            unshifted += found;
            let fine = f64::from(found) >= expected as f64 * DOTS_KEPT;
            // Smoke may spoil a single frame.
            misses = if fine { 0 } else { misses + 1 };
            if misses >= 2 {
                return false;
            }
            halfway |= fine && expected >= grid.len() / 2;
        }
        halfway
            && drift(&matches, field().map(|p| map.to_picture(p))) < DRIFT_PX
            && shifted.iter().all(|&s| s < unshifted)
    }

    /// Dots found in the frame taken at `at`.
    pub fn measured(&mut self, dots: &[(Point, Point)], at: Instant, now: Instant) {
        let Run::Measuring { since } = self.run else {
            return;
        };
        if at <= since {
            return;
        }
        let map = (dots.len() >= DOTS_NEEDED)
            .then(|| Calibration::fit(dots))
            .flatten()
            .filter(|c| c.inliers >= DOTS_NEEDED && c.rms_px < 0.7);
        if let Some(map) = map {
            if !self.stayed(&map) {
                self.disarm();
                return self.notify(
                    Level::Danger,
                    "The scrap moved while it was marked, or was hidden. Hold it down and \
                     calibrate on a fresh spot."
                        .into(),
                );
            }
            let rms = map.rms_px;
            let camera = Camera {
                map,
                scale: None,
                grid: dots.to_vec(),
                axis: Some(self.axis),
            };
            self.disarm();
            if !self.save("camera.json", &camera) {
                return;
            }
            self.camera = Some(camera);
            // Learned tag positions came through the old calibration.
            if let Some(job) = &mut self.job {
                job.learned(Default::default());
            }
            self.look_afresh();
            self.save_job();
            let next = match self.workspace {
                WorkspaceMode::Shots => " Learn the tags next.",
                WorkspaceMode::Studio => "",
            };
            self.notify(
                Level::Good,
                format!("Camera calibrated, {rms:.2} pixels of error.{next}"),
            );
        } else if now.duration_since(since) > MEASURE_FOR {
            self.disarm();
            self.notify(
                Level::Danger,
                format!(
                    "Found only {} of 80 dots. Check light and focus, then try fresh material.",
                    dots.len()
                ),
            );
        }
    }

    /// Why the machine must not mark right now.
    fn obstacle(&self, now: Instant) -> Option<String> {
        if !self.machine.connected {
            return Some("The laser is not connected.".into());
        }
        if self.machine.door_open && !self.ignore_door {
            return Some("Close the door.".into());
        }
        let Some(sight) = self.fresh(now) else {
            return Some("No picture from the camera.".into());
        };
        if !self.watches_field() {
            if let Some(reason) = self.misplaced(sight) {
                return Some(reason.into());
            }
        }
        let watched = match sight.activity {
            _ if self.want_reference.is_some() => "Take your hands and tools away.",
            None => "Getting a clear view.",
            Some(a) if undisturbed(a) => "",
            Some(a) if !a.valid => "Too much of the face is outside the picture.",
            Some(a) if a.obstructed > MAX_OBSTRUCTED || a.nearby > MAX_NEARBY => {
                "Take your hands and tools away."
            }
            Some(a) if a.activity > MAX_ACTIVITY => "Something is moving.",
            Some(_) => "Part of the face was never seen clear. Take a new clear picture.",
        };
        if !watched.is_empty() {
            return Some(watched.into());
        }
        let still = self
            .still_since
            .is_some_and(|(since, _)| now.duration_since(since) >= STILL_FOR);
        (!still && !self.watches_field()).then(|| "Let go and hold still.".into())
    }

    /// Why this view of the tags cannot be trusted to place marks.
    fn misplaced(&self, sight: &Sight) -> Option<&'static str> {
        let Some(fit) = sight.fit else {
            return Some("The tags are out of sight.");
        };
        if fit.tags_used < MIN_TAGS {
            return Some("Only one tag is visible.");
        }
        if fit.rms_mm > MAX_RMS_MM {
            return Some("The tags do not line up. Did one peel off, or is the part tilted?");
        }
        let expected = self.camera.as_ref().and_then(|c| c.scale);
        expected
            .is_none_or(|s| (fit.scale / s - 1.0).abs() > MAX_SCALE_CHANGE)
            .then_some("The part is not at the calibrated height.")
    }

    fn fresh(&self, now: Instant) -> Option<&Sight> {
        self.sight
            .as_ref()
            .filter(|s| now.saturating_duration_since(s.at) <= FRESH)
    }

    /// Works out the guidance once per frame or change, it is too slow to do on every status.
    fn look_again(&mut self) {
        self.placement = (|| {
            let fit = self.sight.as_ref()?.fit?;
            let job = self.job.as_ref()?;
            let items = job.reachable(&fit).iter().map(|&i| i as u32).collect();
            guide(&fit, &job.pieces(), items)
        })();
    }

    fn guidance(&self, now: Instant) -> Option<&Guidance> {
        self.fresh(now).and(self.placement.as_ref())
    }

    pub fn phase(&self, now: Instant) -> Phase {
        if let Some((id, message)) = &self.fault {
            return Phase::Fault {
                id: *id,
                message: message.clone(),
            };
        }
        match &self.run {
            Run::Checking { .. } => return Phase::Checking,
            Run::Measuring { .. } => {
                return Phase::Settle {
                    reason: "Measuring the dots. Leave everything where it is.".into(),
                }
            }
            Run::CalibratingPointer { done, found, total } => {
                return Phase::Settle {
                    reason: format!(
                        "Red-pointer calibration: {:.0}% ({found}/{total} dots) — keep bed still…",
                        done * 100.0
                    ),
                }
            }
            Run::Marking { done, .. } => return Phase::Marking { done: *done },
            Run::None | Run::Pressed(_) => {}
        }
        let when_clear = || match self.obstacle(now) {
            Some(reason) => Phase::Settle { reason },
            None => Phase::Ready,
        };
        if self.watches_field() {
            return when_clear();
        }
        if self.workspace == WorkspaceMode::Studio {
            let markable = self.current().is_some_and(|c| c.refusal().is_none());
            return if markable {
                Phase::Disarmed
            } else {
                Phase::Idle
            };
        }
        let Some(job) = &self.job else {
            return Phase::Idle;
        };
        if job.finished() {
            return Phase::Finished;
        }
        if self.mode == Mode::Off {
            return Phase::Disarmed;
        }
        match self.guidance(now) {
            // Between a shot and the next picture.
            None if self.sight.is_none() => Phase::Settle {
                reason: "One moment.".into(),
            },
            None => Phase::FindPart,
            Some(g) if !g.fits => Phase::Position,
            Some(_) => when_clear(),
        }
    }

    pub fn task(&mut self, now: Instant) -> Task {
        let current = self.fault.as_ref().map(|f| f.0);
        if let Some(fault) = self.inspected.take().filter(|&f| Some(f) == current) {
            return Task::Settle(fault);
        }
        if self.calibrating_pointer() {
            return Task::CalibratePointer;
        }
        if self.mode != Mode::Off && !self.busy() && now.duration_since(self.touched) > IDLE_AFTER {
            self.disarm();
            self.notify(Level::Info, "Disarmed after 20 quiet minutes.".into());
        }
        if now.duration_since(self.touched) > IDLE_AFTER {
            self.framing = None;
        }
        if let Some(outlines) = &self.framing {
            return Task::Point(outlines.clone());
        }
        match self.phase(now) {
            Phase::Checking => Task::Check,
            Phase::Position | Phase::Settle { .. } | Phase::Ready if !self.measuring() => {
                Task::Point(vec![self.outline(now)])
            }
            _ => Task::Rest,
        }
    }

    /// What the red pointer traces: everything the pedal would mark when the shot fits,
    /// otherwise the field.
    fn outline(&self, now: Instant) -> Vec<Point> {
        let whole = field().to_vec();
        if self.watches_field() {
            let work = self.current().filter(|_| self.mode == Mode::Studio);
            return work.map_or(whole, |c| c.outline.clone());
        }
        let outline = || {
            let fit = self.fresh(now)?.fit?;
            let guidance = self.guidance(now).filter(|g| g.fits)?;
            let hull = self.job.as_ref()?.outline(&guidance.items);
            Some(hull.into_iter().map(|p| fit.to_galvo(p)).collect())
        };
        outline()
            .filter(|p: &Vec<Point>| p.len() > 2 && p.iter().all(|&g| in_field(g)))
            .unwrap_or(whole)
    }

    /// Active red-pointer framing polygons in galvo millimetres, if the pointer is tracing right
    /// now (or while checking right after a framing phase), so vision can mask out laser glare.
    pub fn pointer_outlines(&self, now: Instant) -> Vec<Vec<Point>> {
        if let Some(outlines) = &self.framing {
            return outlines.clone();
        }
        match self.phase(now) {
            Phase::Position | Phase::Settle { .. } | Phase::Ready | Phase::Checking
                if !self.measuring() =>
            {
                vec![self.outline(now)]
            }
            _ => Vec::new(),
        }
    }

    /// Takes in what the controller reports.
    pub fn inputs(&mut self, s: &Status, now: Instant) {
        self.machine.door_open = s.inputs.door_open();
        self.machine.pedal_down = s.inputs.pedal_down();
        self.machine.head_z = Some(s.axis);
        self.axis = s.axis;
        self.drop_stale_press(now);
        let ready = self.phase(now) == Phase::Ready;
        self.rested = ready && (self.rested || !self.machine.pedal_down);
        let (agreed, z_moving) = match &self.run {
            Run::Checking { consent, .. } => (consent.axis, false),
            Run::Marking {
                consent, z_moving, ..
            } => (consent.axis, *z_moving),
            _ => return,
        };
        if !z_moving && s.axis != agreed {
            self.cancel("the head moving");
        }
        if self.machine.door_open && !self.ignore_door {
            self.cancel("the door opening");
        }
    }

    /// A press only counts while everything stays ready.
    fn drop_stale_press(&mut self, now: Instant) {
        if matches!(self.run, Run::Pressed(_)) && self.phase(now) != Phase::Ready {
            self.forget_press();
        }
    }

    pub fn pedal(&mut self, event: PedalEvent, now: Instant) {
        self.touched = now;
        let run = match &self.run {
            Run::Pressed(_) | Run::None => std::mem::replace(&mut self.run, Run::None),
            Run::Checking { .. } if event == PedalEvent::Pressed => {
                return self.cancel("the pedal");
            }
            _ => return,
        };
        let phase = self.phase(now);
        match (event, run, phase) {
            (PedalEvent::Pressed, _, Phase::Ready) if !self.rested => {
                self.notify(Level::Warning, "Let go of the pedal, then press.".into());
            }
            (PedalEvent::Pressed, _, Phase::Ready) => {
                let items = |g: &Guidance| g.items.iter().map(|&i| i as usize).collect();
                let part = self.mode == Mode::Shots;
                self.run = Run::Pressed(Consent {
                    fit: self.fresh(now).and_then(|s| s.fit).filter(|_| part),
                    items: self
                        .guidance(now)
                        .filter(|_| part)
                        .map_or(Vec::new(), items),
                    studio: self
                        .current()
                        .filter(|_| self.mode == Mode::Studio)
                        .cloned(),
                    axis: self.axis,
                });
            }
            (PedalEvent::Pressed, _, Phase::Settle { reason }) => {
                self.notify(Level::Warning, format!("Not yet. {reason}"));
            }
            (PedalEvent::Pressed, _, Phase::Position) => {
                self.notify(Level::Warning, "Not yet. The shot does not fit.".into());
            }
            (PedalEvent::Released, Run::Pressed(consent), Phase::Ready) => {
                self.run = Run::Checking {
                    clicked: now,
                    consent,
                };
            }
            _ => {}
        }
    }

    /// Final checks after the click. `None` means ask again shortly.
    pub fn prepare(&mut self, now: Instant) -> Option<Result<Firing, String>> {
        let Run::Checking { clicked, consent } = &self.run else {
            return Some(Err("Cancelled.".into()));
        };
        if let Some(by) = &self.stop {
            return Some(Err(format!("Cancelled by {by}.")));
        }
        if now.duration_since(*clicked) > CHECK_FOR {
            return Some(Err("The checks took too long. Press again.".into()));
        }
        if self
            .fresh(now)
            .is_none_or(|s| s.at < *clicked + AFTER_CLICK)
        {
            return None;
        }
        if let Some(reason) = self.obstacle(now) {
            return Some(Err(reason));
        }
        let seen = self.fresh(now)?.at;
        let fit = self.fresh(now)?.fit;
        if let Some(agreed) = consent.fit {
            if fit.is_none_or(|f| displacement(&agreed, &f) > SLIP_MM) {
                return Some(Err("The part moved after the press.".into()));
            }
        }
        let consent = Consent {
            fit: consent.fit.and(fit),
            ..consent.clone()
        };
        let Some(firing) = self.compose(&consent) else {
            return Some(Err("Nothing to mark here.".into()));
        };
        // On disk before the laser starts, so a crash cannot make these look unmarked.
        if let Some(job) = &mut self.job {
            job.saved.firing = firing.ends.iter().map(|e| e.0).collect();
        }
        if !self.save_job() {
            return Some(Err("The job could not be saved.".into()));
        }
        let on_watched = |g: Point| match (consent.fit, &self.job) {
            (Some(fit), Some(job)) => {
                let p = fit.to_face(g);
                Point::new(p.x / job.design.width, p.y / job.design.height)
            }
            _ => on_field(g),
        };
        let lines = match &firing.studio {
            Some(compiled) => compiled.lines.clone(),
            None => {
                let strokes = firing.groups.iter().flat_map(|g| &g.strokes);
                let watched = strokes.map(|s| (on_watched(s.from), on_watched(s.to)));
                Arc::new(watched.collect())
            }
        };
        self.run = Run::Marking {
            since: now,
            done: 0.0,
            due: Some(now + START_WITHIN),
            lines,
            begun: 0,
            slips: 0,
            seen,
            fine: true,
            z_moving: false,
            consent,
        };
        Some(Ok(firing))
    }

    /// Marks the Z axis as intentionally moving during an isolated dark Z step between cut passes.
    pub fn begin_z_move(&mut self) {
        if let Run::Marking { z_moving, .. } = &mut self.run {
            *z_moving = true;
        }
    }

    /// Re-locks the consented Z-axis counter after a commanded Z move finishes.
    pub fn end_z_move(&mut self, axis: i64) {
        if let Run::Marking {
            consent, z_moving, ..
        } = &mut self.run
        {
            consent.axis = axis;
            *z_moving = false;
        }
    }

    /// Nothing was sent to the laser after all.
    pub fn not_started(&mut self, reason: &str) {
        self.forget_press();
        if self.stop.is_some() {
            self.disarm();
        }
        if let Some(job) = &mut self.job {
            job.saved.firing.clear();
        }
        self.save_job();
        self.notify(Level::Warning, format!("Not marked. {reason}"));
    }

    fn compose(&self, consent: &Consent) -> Option<Firing> {
        if self.mode == Mode::Studio {
            // Exactly what was agreed to, or nothing.
            let agreed = consent.studio.as_ref()?;
            let current = self.current().is_some_and(|c| Arc::ptr_eq(c, agreed));
            return (current && agreed.refusal().is_none()).then(|| Firing {
                name: format!("studio {} v{}", agreed.doc_name, agreed.version),
                groups: Vec::new(),
                studio: Some(agreed.clone()),
                ends: Vec::new(),
                ignore_door: self.ignore_door,
            });
        }
        let Some(fit) = consent.fit else {
            return (self.mode == Mode::Calibrate).then(|| Firing {
                name: "calibration grid".into(),
                groups: vec![Group {
                    pen: DOT_PEN,
                    strokes: dots(),
                }],
                studio: None,
                ends: Vec::new(),
                ignore_door: self.ignore_door,
            });
        };
        let job = self.job.as_ref()?;
        // A tiny drift since the press may have pushed a piece at the edge out of reach.
        let reachable = job.reachable(&fit);
        let mut chosen = consent.items.clone();
        chosen.retain(|i| reachable.contains(i));
        let mut ends = Vec::new();
        let mut count = 0;
        let groups: Vec<Group> = art::hatch::fill(&job.design.items, &chosen)
            .into_iter()
            .map(|work| {
                let mut strokes = Vec::new();
                for (item, lines) in work.items {
                    count += lines.len();
                    ends.push((item, count));
                    strokes.extend(lines.into_iter().map(|s| Stroke {
                        from: fit.to_galvo(s.from),
                        to: fit.to_galvo(s.to),
                    }));
                }
                Group {
                    pen: work.pen,
                    strokes,
                }
            })
            .collect();
        (!groups.is_empty()).then(|| Firing {
            name: format!("{} shot {}", job.design.name, job.current_id().unwrap_or(0)),
            groups,
            studio: None,
            ends,
            ignore_door: self.ignore_door,
        })
    }

    /// A list goes out right now, `part` of the way through. `lit` unless it only moves the
    /// mirrors. With it, this many strokes will have begun. Not to be called for a list on
    /// hold, whose lines would hide what it waits for.
    pub fn progress(&mut self, lit: bool, part: f32, strokes: usize) {
        if let Run::Marking {
            done,
            due,
            lines,
            begun,
            ..
        } = &mut self.run
        {
            *done = part;
            let strokes = strokes.clamp(*begun, lines.len());
            if lit {
                let marks = self.marks.get_or_insert_default();
                marks.add(&lines[*begun..strokes]);
                *begun = strokes;
                *due = None;
            }
        }
    }

    /// Whether the next list has to wait, because the newest frame shows something wrong or
    /// is overdue. Either a good frame follows soon, or [`Self::stop_request`] ends it.
    pub fn on_hold(&self, now: Instant) -> bool {
        match &self.run {
            Run::Marking { seen, fine, .. } => {
                !fine || now.saturating_duration_since(*seen) > OVERDUE
            }
            _ => false,
        }
    }

    /// Who wants the laser to stop, if anyone. Asked before every list and all through it.
    pub fn stop_request(&self, now: Instant) -> Option<String> {
        let Run::Marking { seen, due, .. } = &self.run else {
            return Some("a cancelled run".into());
        };
        let late = due.is_some_and(|due| now > due || self.fresh(now).is_none());
        let blind = now.saturating_duration_since(*seen) > BLIND_FOR;
        self.stop
            .clone()
            .or_else(|| late.then(|| "a delay after the checks".into()))
            .or_else(|| blind.then(|| "losing sight of the part".into()))
    }

    /// The laser has run. `finished` and `begun` count strokes. False when that could not be
    /// saved, and then the run must stay on record as unfinished.
    pub fn marked(
        &mut self,
        firing: &Firing,
        finished: usize,
        begun: usize,
        failure: Option<&Fault>,
        now: Instant,
    ) -> bool {
        self.touched = now;
        if let (Some(work), Run::Marking { since, .. }) = (&firing.studio, &self.run) {
            self.runs.push(RunRecord {
                timestamp_unix_s: seconds_now().into(),
                doc_name: work.doc_name.clone(),
                doc_version: work.version,
                passes: work.passes,
                strokes: work.strokes,
                polylines: work.polylines,
                elapsed_seconds: now.saturating_duration_since(*since).as_secs_f64(),
                outcome: match failure {
                    None => "completed",
                    // By a person, or by what the camera or the switches noticed.
                    Some(Fault::Stopped(_)) => "stopped",
                    Some(_) => "fault",
                }
                .into(),
                detail: failure.map(ToString::to_string),
            });
        }
        let stopped = self.stop.take().is_some();
        let mode = self.mode;
        self.forget_press();
        let mut saved = true;
        if let Some(job) = self.job.as_mut().filter(|_| mode == Mode::Shots) {
            let mut start = 0;
            let (mut done, mut cut) = (Vec::new(), Vec::new());
            for &(item, end) in &firing.ends {
                if end <= finished {
                    done.push(item);
                } else if start < begun {
                    cut.push(item);
                }
                start = end;
            }
            job.marked(done, cut);
            saved = self.save_job();
            // The marks are part of the clear view from now on.
            self.want_reference = Some(Wanted::Marks(now));
            self.epoch += 1;
            self.sight = None;
        }
        match failure {
            Some(e) => self.fail(format!("Marking was interrupted: {e}.")),
            None if !saved => self.fail("The shot was marked but could not be saved.".into()),
            None if stopped => {
                self.disarm();
                self.notify(Level::Info, "Stopped, after the shot had finished.".into());
            }
            None if mode == Mode::Calibrate => {
                // One arming is good for one grid.
                self.disarm();
                self.run = Run::Measuring { since: now };
            }
            None if mode == Mode::Studio => {
                // Another press would go over the same marks again.
                self.disarm();
                self.notify(Level::Good, "Done. Arm again to mark the next one.".into());
            }
            None if self.job.as_ref().is_some_and(Job::finished) => {
                self.disarm();
                self.notify(Level::Good, "Every shot is done.".into());
            }
            None => self.notify(Level::Good, "Shot done. Move on to the next one.".into()),
        }
        saved
    }

    /// Something went wrong around the laser. Stays until a person has looked.
    pub fn fail(&mut self, message: String) {
        self.disarm();
        self.faults += 1;
        self.inspected = None;
        let message = match self.fault.take() {
            Some((_, before)) if !before.contains(&message) => format!("{before} {message}"),
            Some((_, before)) => before,
            None => message,
        };
        self.fault = Some((self.faults, message));
    }

    /// The connection to the laser is gone. Nobody's press survives that.
    pub fn disconnected(&mut self, problem: String) {
        if self.mode != Mode::Off {
            self.notify(
                Level::Warning,
                "Disarmed, the laser connection dropped.".into(),
            );
        }
        self.disarm();
        self.inspected = None;
        self.machine.connected = false;
        self.machine.head_z = None;
        self.machine.problem = Some(problem);
    }

    /// The pointer stumbled, so a press made meanwhile does not count.
    pub fn pointer_paused(&mut self) {
        match &self.run {
            Run::Checking { .. } => self.cancel("a stumble of the pointer"),
            Run::None | Run::Pressed(_) => self.forget_press(),
            Run::Marking { .. } | Run::Measuring { .. } | Run::CalibratingPointer { .. } => {}
        }
    }

    /// Whether what became of every piece is safely on disk, so that the record of an
    /// unfinished run may go.
    pub fn accounted_for(&mut self) -> bool {
        if self.orphan {
            let aside = self.data.join(format!("job-{}.json", seconds_now()));
            let moved = std::fs::rename(self.data.join("job.json"), &aside)
                .and_then(|()| std::fs::File::open(&self.data)?.sync_all());
            if let Err(e) = moved {
                self.notify(
                    Level::Danger,
                    format!("Could not put the old job aside: {e}"),
                );
                return false;
            }
            self.orphan = false;
            self.notify(
                Level::Info,
                format!("The old job is kept in {}.", aside.display()),
            );
        }
        self.save_job()
    }

    /// The controller answered normally after the inspection.
    pub fn settled(&mut self, fault: u32) {
        if self.fault.as_ref().is_some_and(|f| f.0 == fault) {
            self.fault = None;
            self.notify(Level::Good, "Cleared. Arm again when you are ready.".into());
        }
    }

    pub fn live(&self, now: Instant) -> Live {
        let sight = self.fresh(now);
        let map = self.camera.as_ref().map(|c| &c.map);
        let still_ms = self.still_since.map_or(0, |(since, _)| {
            now.saturating_duration_since(since).as_millis() as u32
        });
        let tracking = sight.and_then(|s| s.fit).and_then(|fit| {
            let face = self.job.as_ref()?.face();
            let picture = face.map(|p| map.map_or(p, |m| m.to_picture(fit.to_galvo(p))));
            Some(Tracking {
                angle: fit.pose.angle,
                rms_mm: fit.rms_mm,
                tags_used: fit.tags_used,
                still_ms,
                face_to_picture: homography(face, picture)?,
            })
        });
        let shown = map.cloned().unwrap_or_default();
        let mut machine = self.machine.clone();
        machine.calibrated_z = self.camera.as_ref().and_then(|c| c.axis);
        Live {
            phase: self.phase(now),
            mode: self.workspace,
            armed: self.mode != Mode::Off,
            door_ignored: self.ignore_door,
            machine,
            calibration: match (self.mode, &self.camera) {
                (Mode::Calibrate, _) => Calibrated::Running,
                _ if self.measuring() || self.calibrating_pointer() => Calibrated::Running,
                (_, Some(_)) => Calibrated::Done,
                (_, None) => Calibrated::Missing,
            },
            camera_map: shown.as_camera_map(),
            bed_orientation: self.orientation,
            picture: sight.map_or((2028, 1520), |s| s.picture),
            tags: sight.map_or(Vec::new(), |s| s.tags.clone()),
            tracking,
            guidance: self.guidance(now).cloned(),
            views: self.views.len() as u32,
            shot: self.job.as_ref().and_then(Job::current_id),
            field: field().map(|p| shown.to_picture(p)).to_vec(),
            framing: self.framing.is_some(),
            studio_doc_version: self.doc.version,
            frames_per_second: self.fps,
        }
    }

    /// Switches to Studio mode (when idle) and replaces the active Studio document.
    pub(crate) fn stage_studio(
        &mut self,
        doc: Document,
        now: Instant,
    ) -> Result<Arc<Document>, String> {
        if self.busy() {
            return Err("Wait until marking finishes before staging new artwork.".into());
        }
        if self.workspace != WorkspaceMode::Studio {
            self.disarm();
            self.framing = None;
            self.workspace = WorkspaceMode::Studio;
        }
        self.update(doc, now)
    }

    /// Live AprilTag workpiece alignment mapped into current Studio bed coordinates, if tracked.
    pub(crate) fn workpiece_alignment(
        &self,
        now: Instant,
    ) -> Option<shared::WorkpieceAlignmentInfo> {
        let sight = self.fresh(now)?;
        let fit = sight.fit.as_ref()?;
        let to_bed = |p: Point| {
            self.orientation
                .from_base_bed(shared::galvo_to_bed(fit.to_galvo(p)))
        };
        let o = to_bed(Point::new(0.0, 0.0));
        let ex = to_bed(Point::new(1.0, 0.0));
        let ey = to_bed(Point::new(0.0, 1.0));
        let workpiece_to_bed =
            shared::Affine2D([ex.x - o.x, ex.y - o.y, ey.x - o.x, ey.y - o.y, o.x, o.y]);
        let face_to_picture = self.job.as_ref().and_then(|job| {
            let map = self.camera.as_ref().map(|c| &c.map);
            let face = job.face();
            let picture = face.map(|p| map.map_or(p, |m| m.to_picture(fit.to_galvo(p))));
            homography(face, picture)
        });
        Some(shared::WorkpieceAlignmentInfo {
            source: "apriltag".into(),
            label: self.job.as_ref().map(|j| j.design.name.clone()),
            pose: Some(fit.pose),
            rms_mm: Some(fit.rms_mm),
            tags_used: fit.tags_used as usize,
            workpiece_to_bed,
            face_to_picture,
        })
    }
}
