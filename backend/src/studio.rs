//! The Studio document on its way to the laser: checked, kept on disk and compiled. All the
//! slow work happens here, without holding the engine.

use crate::engine::Engine;
use crate::geometry::{hull, on_field};
use crate::library::History;
use crate::{files, lock};
use art::studio::{compile_document, AssetLookup, CompiledJob};
use laser::records::{
    marking_studio, List, Stroke, StudioGroup, Z_MAX_PULSES, Z_MAX_TRAVEL_MM, Z_PULSES_PER_MM,
    Z_SPEED_MM_S,
};
use serde::{Deserialize, Serialize};
use shared::{
    bed_in_field, BedOrientation, Document, Level, ObjId, ObjectKind, Point, StudioDiagnostic,
    ToolpathPreview, WorkspaceMode,
};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const WORKSPACE: &str = "workspace.json";
const LOOK_EVERY: Duration = Duration::from_millis(50);
/// Ids that JavaScript numbers can hold.
const LARGEST_ID: ObjId = 1 << 53;
/// Groups inside groups. The document's own functions give up at 64.
const DEEPEST: usize = 60;
/// More than this, counting repetitions, does not fit in the memory of a Pi with the rest.
const MOST_LINES: usize = 1_000_000;

/// What is kept in [`WORKSPACE`].
#[derive(Serialize, Deserialize)]
pub struct Workspace<D> {
    pub mode: WorkspaceMode,
    pub doc: D,
    #[serde(default)]
    pub orientation: BedOrientation,
}

/// One sequential step in a compiled Studio run.
#[derive(Debug, Clone, PartialEq)]
pub enum StudioStep {
    /// Execute UV marking lists with mirrors only (Z locked).
    Mark(Vec<List>),
    /// Isolated dark Z-axis move in motor pulses (`< 0` steps head DOWN, `> 0` steps head UP).
    MoveZ { pulses: i32 },
    /// Return Z axis UP to the exact starting work-surface axis counter recorded at preflight.
    ReturnZSurface,
}

/// A document ready for the laser, or the reasons why it is not.
#[derive(Debug, PartialEq)]
pub struct Compiled {
    pub version: u64,
    pub orientation: BedOrientation,
    pub doc_name: String,
    /// Total scheduled passes (including repetitions and Z layers) plus single-pass geometry counts, for the history.
    pub passes: usize,
    pub strokes: usize,
    pub polylines: usize,
    /// Empty unless the preview says it is valid.
    pub lists: Vec<List>,
    /// Sequential execution plan (marking batches interleaved with isolated dark Z moves).
    pub steps: Vec<StudioStep>,
    /// Every line in order, on the watched field.
    pub lines: Arc<Vec<(Point, Point)>>,
    /// Around everything that gets marked, in laser millimetres.
    pub outline: Vec<Point>,
    pub preview: ToolpathPreview,
}

impl Compiled {
    /// Why this cannot be marked.
    pub fn refusal(&self) -> Option<String> {
        let problem = |d: &&StudioDiagnostic| d.level == Level::Danger;
        if self.preview.valid_to_arm {
            None
        } else if let Some(d) = self.preview.diagnostics.iter().find(problem) {
            Some(d.message.clone())
        } else if !self.preview.out_of_field.is_empty() {
            Some("Part of the work is outside the laser field.".into())
        } else {
            Some("There is nothing to mark.".into())
        }
    }
}

thread_local! {
    static CONTAINED: Cell<bool> = const { Cell::new(false) };
}

/// Whether a panic on this thread is caught, and no reason to stop the service.
pub fn is_contained() -> bool {
    CONTAINED.get()
}

/// Runs code that works on whatever people upload. If it panics, only the upload fails.
pub fn contained<T>(work: impl FnOnce() -> T) -> Result<T, String> {
    CONTAINED.set(true);
    let result = catch_unwind(AssertUnwindSafe(work));
    CONTAINED.set(false);
    result.map_err(|_| "This artwork broke the program that prepares it.".into())
}

/// Whether the rest of the program can work with this document. Browsers are not trusted
/// with that, and a group inside itself would never end.
pub fn sound(doc: &Document) -> Result<(), String> {
    let parents: HashMap<ObjId, Option<ObjId>> =
        doc.objects.iter().map(|o| (o.id, o.parent)).collect();
    if parents.len() != doc.objects.len() {
        return Err("Two objects have the same id.".into());
    }
    let groups: HashSet<ObjId> = doc
        .objects
        .iter()
        .filter(|o| matches!(o.kind, ObjectKind::Group))
        .map(|o| o.id)
        .collect();
    let ids = doc.color_rules.iter().map(|r| r.id);
    if ids
        .chain(parents.keys().copied())
        .any(|id| id >= LARGEST_ID)
    {
        return Err("An id is too large.".into());
    }
    for object in &doc.objects {
        let mut above = object.parent;
        let mut depth = 0;
        while let Some(id) = above {
            if !groups.contains(&id) {
                return Err(format!(
                    "{} is in a group that does not exist.",
                    object.name
                ));
            }
            depth += 1;
            if depth > DEEPEST {
                return Err(format!("{} is in too many groups.", object.name));
            }
            above = parents[&id];
        }
        if let ObjectKind::Raster { asset_id, .. } = &object.kind {
            if !Assets::is_id(asset_id) {
                return Err(format!("{} has no usable picture.", object.name));
            }
        }
    }
    Ok(())
}

/// Pictures people uploaded. They are never changed or removed, since undoing a deletion in
/// the browser brings them back.
#[derive(Clone)]
pub struct Assets(pub PathBuf);

impl Assets {
    /// Names only, never paths.
    pub fn is_id(id: &str) -> bool {
        let plain = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
        (1..=64).contains(&id.len()) && id.chars().all(plain)
    }

    /// The same bytes get the same id. FNV-1a, and the length.
    pub fn id_of(bytes: &[u8]) -> String {
        let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        format!("img-{hash:016x}-{:x}", bytes.len())
    }

    pub fn add(&self, id: &str, bytes: &[u8]) -> Result<(), String> {
        if !Self::is_id(id) {
            return Err("That is no name for a picture.".into());
        }
        match self.read(id) {
            Some(before) if before == bytes => Ok(()),
            Some(_) => Err("There is another picture with that name.".into()),
            None => files::replace(&self.0, id, bytes)
                .map_err(|e| format!("The picture could not be saved: {e}")),
        }
    }

    pub fn read(&self, id: &str) -> Option<Vec<u8>> {
        Self::is_id(id)
            .then(|| std::fs::read(self.0.join(id)).ok())
            .flatten()
    }
}

/// The pictures of the current document, kept in memory while it is being edited.
#[derive(Default)]
struct Loaded(HashMap<String, Vec<u8>>);

impl Loaded {
    fn follow(&mut self, doc: &Document, assets: &Assets) {
        let wanted: HashSet<&str> = doc
            .objects
            .iter()
            .filter_map(|o| match &o.kind {
                ObjectKind::Raster { asset_id, .. } => Some(asset_id.as_str()),
                _ => None,
            })
            .collect();
        self.0.retain(|id, _| wanted.contains(id.as_str()));
        for id in wanted {
            if !self.0.contains_key(id) {
                if let Some(bytes) = assets.read(id) {
                    self.0.insert(id.into(), bytes);
                }
            }
        }
    }
}

impl AssetLookup for Loaded {
    fn get_bytes(&self, id: &str) -> Option<&[u8]> {
        self.0.get(id).map(Vec::as_slice)
    }
}

struct PlannedGroup {
    group: StudioGroup,
    z_step_mm: f64,
    z_steps: u8,
}

impl PlannedGroup {
    fn z_layers(&self) -> u8 {
        if self.z_step_mm.is_finite() && self.z_step_mm > 0.0 && self.z_steps > 1 {
            self.z_steps
        } else {
            1
        }
    }
}

/// The passes in laser millimetres. Checks again that everything is within the field.
fn groups(job: &CompiledJob, orientation: BedOrientation) -> Result<Vec<PlannedGroup>, String> {
    let place = |p: Point| {
        if bed_in_field(p) {
            Ok(orientation.bed_to_galvo(p))
        } else {
            Err("Part of the work is outside the laser field.".to_owned())
        }
    };
    let mut out = Vec::new();
    for pass in &job.passes {
        let mut strokes = Vec::with_capacity(pass.strokes.len());
        for &(_, a, b) in pass.strokes.iter().filter(|s| s.1 != s.2) {
            strokes.push(Stroke {
                from: place(a)?,
                to: place(b)?,
            });
        }
        let mut polylines = Vec::with_capacity(pass.polylines.len());
        for (_, points, closed) in &pass.polylines {
            let mut line = points
                .iter()
                .chain(points.first().filter(|_| *closed))
                .map(|&p| place(p))
                .collect::<Result<Vec<_>, _>>()?;
            line.dedup();
            if line.len() > 1 {
                polylines.push(line);
            }
        }
        if !strokes.is_empty() || !polylines.is_empty() {
            out.push(PlannedGroup {
                group: StudioGroup {
                    pen: pass.pen,
                    strokes,
                    polylines,
                    cooldown_ms: pass.cooldown_ms,
                },
                z_step_mm: pass.z_step_mm,
                z_steps: pass.z_steps,
            });
        }
    }
    Ok(out)
}

fn z_move_seconds(pulses: i32) -> f64 {
    f64::from(pulses.unsigned_abs()) / Z_PULSES_PER_MM / Z_SPEED_MM_S + 0.25
}

/// Everything the laser needs, worked out ahead of time, so that nothing is left to compute
/// between the pedal and the first line.
pub fn ready(doc: &Document, orientation: BedOrientation, job: CompiledJob) -> Compiled {
    let built = groups(&job, orientation).and_then(|planned| {
        let lines = |p: &PlannedGroup| {
            p.group.lines().count() * usize::from(p.group.pen.passes) * usize::from(p.z_layers())
        };
        if planned.iter().map(lines).sum::<usize>() > MOST_LINES {
            return Err("This is too much for one run. Use a coarser pitch or split it.".into());
        }
        let mut steps = Vec::new();
        let mut lists = Vec::new();
        let mut total_seconds = 0.0;
        let mut pending: Vec<StudioGroup> = Vec::new();

        let flush = |pending: &mut Vec<StudioGroup>,
                     steps: &mut Vec<StudioStep>,
                     lists: &mut Vec<List>,
                     total_seconds: &mut f64|
         -> Result<(), String> {
            if pending.is_empty() {
                return Ok(());
            }
            let batch = marking_studio(pending).map_err(|e| e.to_string())?;
            pending.clear();
            if !batch.is_empty() {
                *total_seconds += batch.iter().map(|l| l.seconds).sum::<f64>();
                lists.extend(batch.iter().cloned());
                steps.push(StudioStep::Mark(batch));
            }
            Ok(())
        };

        for item in &planned {
            let layers = item.z_layers();
            if layers == 1 {
                pending.push(item.group.clone());
                continue;
            }
            flush(&mut pending, &mut steps, &mut lists, &mut total_seconds)?;
            let total_drop = item.z_step_mm * f64::from(layers - 1);
            if !total_drop.is_finite() || total_drop > Z_MAX_TRAVEL_MM {
                return Err(format!(
                    "Total Z step-down ({total_drop:.2} mm) exceeds the {Z_MAX_TRAVEL_MM:.1} mm safety limit."
                ));
            }
            let step_pulses = (item.z_step_mm * Z_PULSES_PER_MM).round() as i32;
            if step_pulses <= 0 {
                return Err("Z step is smaller than one motor pulse (0.00125 mm).".into());
            }
            let total_pulses = i64::from(step_pulses) * i64::from(layers - 1);
            if total_pulses > i64::from(Z_MAX_PULSES) {
                return Err(format!(
                    "Total Z step-down exceeds the {Z_MAX_TRAVEL_MM:.1} mm safety limit."
                ));
            }
            let layer_lists =
                marking_studio(std::slice::from_ref(&item.group)).map_err(|e| e.to_string())?;
            if layer_lists.is_empty() {
                continue;
            }
            let layer_seconds: f64 = layer_lists.iter().map(|l| l.seconds).sum();
            let step_seconds = z_move_seconds(step_pulses);
            for layer in 0..layers {
                if layer > 0 {
                    steps.push(StudioStep::MoveZ {
                        pulses: -step_pulses,
                    });
                    total_seconds += step_seconds;
                }
                lists.extend(layer_lists.iter().cloned());
                steps.push(StudioStep::Mark(layer_lists.clone()));
                total_seconds += layer_seconds;
            }
            steps.push(StudioStep::ReturnZSurface);
            total_seconds += z_move_seconds(total_pulses as i32);
        }
        flush(&mut pending, &mut steps, &mut lists, &mut total_seconds)?;
        let total_passes: usize = planned
            .iter()
            .map(|p| usize::from(p.group.pen.passes) * usize::from(p.z_layers()))
            .sum();
        let groups: Vec<StudioGroup> = planned.into_iter().map(|p| p.group).collect();
        Ok((groups, total_passes, lists, steps, total_seconds))
    });
    let mut preview = job.preview;
    preview.doc_version = doc.version;
    let (groups, total_passes, lists, steps, total_seconds) = match built {
        Ok((groups, total_passes, lists, steps, total_seconds))
            if preview.valid_to_arm && !lists.is_empty() =>
        {
            (groups, total_passes, lists, steps, total_seconds)
        }
        built => {
            preview.valid_to_arm = false;
            if let Err(message) = built {
                preview.diagnostics.push(StudioDiagnostic {
                    level: Level::Danger,
                    obj_id: None,
                    message,
                });
            }
            Default::default()
        }
    };
    if preview.valid_to_arm {
        preview.total_seconds = total_seconds;
    }
    let strokes = || groups.iter().flat_map(StudioGroup::lines);
    Compiled {
        version: doc.version,
        orientation,
        doc_name: doc.name.clone(),
        passes: total_passes,
        strokes: groups.iter().map(|g| g.strokes.len()).sum(),
        polylines: groups.iter().map(|g| g.polylines.len()).sum(),
        lists,
        steps,
        lines: Arc::new(
            strokes()
                .map(|s| (on_field(s.from), on_field(s.to)))
                .collect(),
        ),
        outline: hull(strokes().flat_map(|s| [s.from, s.to])),
        preview,
    }
}

fn compile(doc: &Document, orientation: BedOrientation, assets: &Loaded) -> Compiled {
    contained(|| ready(doc, orientation, compile_document(doc, assets))).unwrap_or_else(|message| {
        let preview = ToolpathPreview {
            diagnostics: vec![StudioDiagnostic {
                level: Level::Danger,
                obj_id: None,
                message,
            }],
            ..ToolpathPreview::default()
        };
        let nothing = CompiledJob {
            doc_version: doc.version,
            passes: Vec::new(),
            preview,
        };
        ready(doc, orientation, nothing)
    })
}

/// Compiles `doc` immediately with any referenced raster assets, ready for `Engine::compiled`.
pub fn compile_now(doc: &Document, orientation: BedOrientation, assets: &Assets) -> Arc<Compiled> {
    let mut loaded = Loaded::default();
    loaded.follow(doc, assets);
    Arc::new(compile(doc, orientation, &loaded))
}

/// Compiles the newest document whenever it changes, one at a time.
pub fn keep_compiled(engine: &Mutex<Engine>, assets: &Assets) {
    let mut loaded = Loaded::default();
    loop {
        let changed = lock(engine).uncompiled();
        if let Some((doc, orientation)) = changed {
            loaded.follow(&doc, assets);
            let compiled = Arc::new(compile(&doc, orientation, &loaded));
            lock(engine).compiled(compiled);
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

/// Writes the document, mode, and bed orientation to disk whenever they change, and finished runs
/// to the history.
pub fn keep_saved(engine: &Mutex<Engine>, data: &std::path::Path) {
    let history = History::within(data);
    let current = || {
        let e = lock(engine);
        (e.workspace(), e.doc(), e.orientation())
    };
    let mut saved = current();
    loop {
        let (mode, doc, orientation) = current();
        if mode != saved.0 || !Arc::ptr_eq(&doc, &saved.1) || orientation != saved.2 {
            let workspace = Workspace {
                mode,
                doc: &*doc,
                orientation,
            };
            let written = serde_json::to_vec(&workspace)
                .map_err(std::io::Error::from)
                .and_then(|text| files::replace(data, WORKSPACE, &text));
            if let Err(e) = written {
                let problem = format!("The workspace could not be saved: {e}");
                lock(engine).notify(Level::Danger, problem);
            }
            saved = (mode, doc, orientation);
        }
        let runs = lock(engine).take_runs();
        for run in runs {
            if let Err(e) = history.add(&run) {
                let problem = format!("The run could not be added to the history: {e}");
                lock(engine).notify(Level::Warning, problem);
            }
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use art::studio::CompiledPass;
    use shared::{LaserPen, OpBinding, Rgba, SceneObject, Transform2D};

    fn group(id: ObjId, parent: Option<ObjId>) -> SceneObject {
        SceneObject {
            id,
            name: format!("group {id}"),
            parent,
            visible: true,
            locked: false,
            order: 0,
            transform: Transform2D::default(),
            kind: ObjectKind::Group,
            op: OpBinding::ByColor,
            swatch_color: None,
        }
    }

    fn picture(asset_id: &str) -> SceneObject {
        SceneObject {
            kind: ObjectKind::Raster {
                asset_id: asset_id.into(),
                width_px: 1,
                height_px: 1,
                width_mm: 1.0,
                height_mm: 1.0,
            },
            ..group(1, None)
        }
    }

    #[test]
    fn broken_documents_are_refused() {
        let with = |objects: Vec<SceneObject>| Document {
            objects,
            ..Document::new("test")
        };
        let deep = |n| (0..n).map(|i| group(i, i.checked_sub(1))).collect();
        for good in [vec![], vec![group(2, Some(1)), group(1, None)], deep(50)] {
            assert_eq!(sound(&with(good)), Ok(()));
        }
        assert_eq!(sound(&with(vec![picture("img-1")])), Ok(()));
        for bad in [
            vec![group(1, Some(1))],
            vec![group(1, Some(2)), group(2, Some(1))],
            vec![group(1, Some(7))],
            vec![group(1, None), group(1, None)],
            vec![group(u64::MAX, None)],
            vec![picture("../camera.json")],
            deep(70),
        ] {
            assert!(sound(&with(bad)).is_err());
        }
    }

    #[test]
    fn pictures_keep_their_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let assets = Assets(dir.path().into());
        let id = Assets::id_of(b"abc");
        assert!(Assets::is_id(&id));
        assert_ne!(id, Assets::id_of(b"abd"));
        assets.add(&id, b"abc").unwrap();
        assets.add(&id, b"abc").unwrap();
        assert!(assets.add(&id, b"other").is_err());
        assert_eq!(assets.read(&id).unwrap(), b"abc");
        for bad in ["", "a/b", "..", "a.png", &"x".repeat(65)] {
            assert!(assets.add(bad, b"x").is_err() && assets.read(bad).is_none());
        }
    }

    fn job(pen: LaserPen, points: Vec<Point>, valid_to_arm: bool) -> CompiledJob {
        CompiledJob {
            doc_version: 1,
            passes: vec![CompiledPass {
                label: "test".into(),
                op_badge: "LINE".into(),
                color: Rgba::default(),
                pen,
                cooldown_ms: 0,
                z_step_mm: 0.0,
                z_steps: 1,
                strokes: Vec::new(),
                polylines: vec![(1, points, true)],
                seconds: 0.0,
            }],
            preview: ToolpathPreview {
                valid_to_arm,
                ..ToolpathPreview::default()
            },
        }
    }

    #[test]
    fn only_safe_work_becomes_lists() {
        let doc = Document::new("test");
        let triangle = |x: f64| [(x, 5.0), (12.0, 5.0), (12.0, 9.0)].map(|(x, y)| Point::new(x, y));
        let good = ready(
            &doc,
            BedOrientation::default(),
            job(LaserPen::cf_white(), triangle(2.0).to_vec(), true),
        );
        assert_eq!(good.refusal(), None);
        assert_eq!((good.version, good.lines.len()), (doc.version, 3));
        assert!(good.preview.total_seconds > 0.0);
        assert_eq!(good.steps.len(), 1);
        assert!(matches!(good.steps[0], StudioStep::Mark(_)));
        // Right and down on the bed is towards -y and -x for the laser.
        assert!(good.outline.contains(&Point::new(-5.0, -2.0)));
        // And towards the lower right corner of the picture, where the watched field begins.
        let (from, _) = good.lines[0];
        assert!((from.x - (0.5 - 2.0 / 69.0)).abs() < 1e-9);
        assert!((from.y - (0.5 - 5.0 / 69.0)).abs() < 1e-9);

        // Rotating 90° CW maps screen point (2, 5) to base bed (5, -2) -> galvo (+2, -5).
        let rot90 = BedOrientation::default().rotate_cw();
        let turned = ready(
            &doc,
            rot90,
            job(LaserPen::cf_white(), triangle(2.0).to_vec(), true),
        );
        assert_eq!(turned.orientation, rot90);
        assert!(turned.outline.contains(&Point::new(2.0, -5.0)));

        let mut late = LaserPen::cf_white();
        late.laser_on_delay_us = 5;
        for (pen, x, valid) in [
            (LaserPen::cf_white(), 2.0, false),
            (LaserPen::cf_white(), -34.6, true),
            (LaserPen::cf_white(), f64::NAN, true),
            (LaserPen::simple(9000.0, 25.0, 20.0), 2.0, true),
            (late, 2.0, true),
        ] {
            let bad = ready(
                &doc,
                BedOrientation::default(),
                job(pen, triangle(x).to_vec(), valid),
            );
            assert!(
                bad.refusal().is_some() && bad.lists.is_empty() && bad.steps.is_empty(),
                "{pen:?}"
            );
            assert!(!bad.preview.valid_to_arm);
        }
        let nothing = ready(
            &doc,
            BedOrientation::default(),
            job(LaserPen::cf_white(), Vec::new(), true),
        );
        assert_eq!(nothing.refusal().unwrap(), "There is nothing to mark.");
    }

    #[test]
    fn z_stepped_cut_builds_mark_move_return_steps() {
        let doc = Document::new("z-cut");
        let square = [(0.0, 0.0), (5.0, 0.0), (5.0, 5.0), (0.0, 5.0)]
            .map(|(x, y)| Point::new(x, y))
            .to_vec();
        let mut cj = job(LaserPen::cf_white(), square, true);
        cj.passes[0].z_step_mm = 0.25;
        cj.passes[0].z_steps = 3;
        let compiled = ready(&doc, BedOrientation::default(), cj);
        assert_eq!(compiled.refusal(), None);
        // Mark(layer 0), MoveZ(-200), Mark(layer 1), MoveZ(-200), Mark(layer 2), ReturnZSurface
        assert_eq!(compiled.steps.len(), 6);
        assert!(matches!(compiled.steps[0], StudioStep::Mark(_)));
        assert_eq!(compiled.steps[1], StudioStep::MoveZ { pulses: -200 });
        assert!(matches!(compiled.steps[2], StudioStep::Mark(_)));
        assert_eq!(compiled.steps[3], StudioStep::MoveZ { pulses: -200 });
        assert!(matches!(compiled.steps[4], StudioStep::Mark(_)));
        assert_eq!(compiled.steps[5], StudioStep::ReturnZSurface);
        assert_eq!(compiled.passes, 3);
    }

    #[test]
    fn fill_multi_pass_repeats_laser_lists_and_counts_passes() {
        let make_doc = |passes: u8| {
            let mut doc = Document::new("fill-multi");
            let mut op = shared::LaserOp {
                enabled: true,
                kind: shared::OpKind::Fill(shared::FillParams {
                    pitch_mm: 0.5,
                    ..shared::FillParams::default()
                }),
                pen: LaserPen::cf_white(),
            };
            op.pen.passes = passes;
            let id = doc.alloc_id();
            doc.objects.push(shared::SceneObject {
                id,
                name: "Pad".into(),
                parent: None,
                visible: true,
                locked: false,
                order: 0,
                transform: shared::Transform2D::default(),
                kind: ObjectKind::Primitive(shared::PrimitiveShape::Rect {
                    width: 8.0,
                    height: 4.0,
                    corner_radius: 0.0,
                }),
                op: shared::OpBinding::Custom(op),
                swatch_color: None,
            });
            doc
        };

        let one = compile(
            &make_doc(1),
            BedOrientation::default(),
            &Loaded(HashMap::new()),
        );
        let four = compile(
            &make_doc(4),
            BedOrientation::default(),
            &Loaded(HashMap::new()),
        );
        assert_eq!(one.refusal(), None);
        assert_eq!(four.refusal(), None);
        assert_eq!(one.passes, 1);
        assert_eq!(four.passes, 4);
        assert_eq!(one.preview.passes[0].passes, 1);
        assert_eq!(four.preview.passes[0].passes, 4);
        assert!(four.lists.len() >= one.lists.len() * 4);
        assert!(
            four.preview.total_seconds > one.preview.total_seconds * 3.5,
            "1-pass={}s, 4-pass={}s",
            one.preview.total_seconds,
            four.preview.total_seconds
        );
    }

    #[test]
    fn a_panic_over_artwork_is_only_a_refusal() {
        assert!(contained(|| panic!("odd artwork")).is_err());
        assert!(!is_contained());
        assert_eq!(contained(is_contained), Ok(true));
    }
}
