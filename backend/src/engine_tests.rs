//! Consent, played through frame by frame without a camera or a laser.

use crate::engine::{Camera, Engine, Firing, Sight, Task, Wanted};
use crate::machine::supervise;
use crate::studio::Compiled;
use art::studio::{CompiledJob, CompiledPass};
use art::Design;
use laser::link::{Inputs, Status};
use laser::run::{Next, PedalEvent};
use laser::Fault;
use shared::{
    ClientMsg, Document, LaserPen, Level, ObjectKind, OpBinding, Phase, Point, Pose, Rgba,
    SceneObject, TagMap, TagPlacement, ToolpathPreview, Transform2D, WorkspaceMode,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use vision::{Activity, Calibration, Fit};

const SHOTS: ClientMsg = ClientMsg::SetMode {
    mode: WorkspaceMode::Shots,
};
const STUDIO: ClientMsg = ClientMsg::SetMode {
    mode: WorkspaceMode::Studio,
};

const FRAME: Duration = Duration::from_millis(100);
const RESTING: u32 = 0xffff_fffd;
const PEDAL_DOWN: u32 = 0xffff_fffc;
const DOOR_OPEN: u32 = 0xffff_ffff;

const CLEAR: Activity = Activity {
    activity: 0.0,
    obstructed: 0.0,
    visible_fraction: 1.0,
    reference_overlap: 1.0,
    nearby: 0.0,
    nearby_overlap: 1.0,
    valid: true,
};
const HAND: Activity = Activity {
    obstructed: 0.24,
    nearby: 0.24,
    ..CLEAR
};
/// Small for the whole face, but in the way of the beam.
const FINGER: Activity = Activity {
    obstructed: 0.05,
    nearby: 0.2,
    ..CLEAR
};
const HIDDEN: Activity = Activity {
    valid: false,
    ..CLEAR
};

/// Two squares too far apart for one shot.
fn design() -> Design {
    Design::parse(
        "test",
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="110mm" height="40mm" viewBox="0 0 110 40">
<g id="engrave"><path d="M20 15H30V25H20Z"/><path d="M90 15H100V25H90Z"/></g></svg>"#,
    )
    .unwrap()
}

/// The first square in the middle of the field, moved right by this much.
fn lying(right: f64) -> Fit {
    Fit {
        pose: Pose {
            x: 20.0,
            y: 25.0 - right,
            angle: 0.0,
        },
        scale: 1.0,
        rms_mm: 0.01,
        tags_used: 4,
    }
}

struct Play {
    engine: Engine,
    now: Instant,
    inputs: u32,
    axis: i64,
    fit: Option<Fit>,
    view: Activity,
    _dir: tempfile::TempDir,
}

/// Finished straight away with a toolpath: this many sides of a square, around the middle.
fn toolpath(doc: &Document, sides: usize, valid: bool) -> Arc<Compiled> {
    toolpath_oriented(doc, shared::BedOrientation::default(), sides, valid)
}

fn toolpath_oriented(
    doc: &Document,
    orientation: shared::BedOrientation,
    sides: usize,
    valid: bool,
) -> Arc<Compiled> {
    let corners = [(-5.0, -5.0), (5.0, -5.0), (5.0, 5.0), (-5.0, 5.0)];
    let polyline = |_| {
        let corners = corners.map(|(x, y)| Point::new(x, y)).to_vec();
        (100, corners, true)
    };
    let pass = CompiledPass {
        label: "Square".into(),
        op_badge: "LINE".into(),
        color: Rgba::default(),
        pen: LaserPen {
            continuous_polylines: true,
            ..LaserPen::cf_white()
        },
        cooldown_ms: 0,
        z_step_mm: 0.0,
        z_steps: 1,
        strokes: Vec::new(),
        polylines: (0..sides / 4).map(polyline).collect(),
        seconds: 1.0,
    };
    let job = CompiledJob {
        doc_version: doc.version,
        passes: vec![pass],
        preview: ToolpathPreview {
            valid_to_arm: valid,
            ..ToolpathPreview::default()
        },
    };
    Arc::new(crate::studio::ready(doc, orientation, job))
}

impl Play {
    /// Scrap on the bed and a toolpath for it, armed and ready. No tag is in sight.
    fn studio() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let mut engine = Engine::new(dir.path().into(), true, now);
        engine.machine.connected = true;
        engine.camera = Some(Camera {
            map: Calibration::default(),
            scale: None,
            grid: Vec::new(),
            axis: Some(7),
        });
        let mut play = Self {
            engine,
            now,
            inputs: RESTING,
            axis: 7,
            fit: None,
            view: CLEAR,
            _dir: dir,
        };
        play.compile();
        play.frames(3);
        assert_eq!(play.phase(), Phase::Disarmed);
        play.arm_studio();
        play.frames(20);
        assert_eq!(play.phase(), Phase::Ready);
        play
    }

    fn compile(&mut self) {
        let doc = self.engine.doc();
        let orient = self.engine.orientation();
        let compiled = toolpath_oriented(&doc, orient, 40, true);
        self.engine.compiled(compiled);
    }

    fn arm_studio(&mut self) {
        let arm = ClientMsg::ArmStudio {
            ignore_door: false,
            ignore_calibration: false,
        };
        self.engine.handle(arm, self.now);
    }

    fn armed(&self) -> bool {
        self.engine.live(self.now).armed
    }

    fn edit(&mut self) {
        let doc = Box::new(Document::clone(&self.engine.doc()));
        self.engine
            .handle(ClientMsg::UpdateDocument { doc }, self.now);
    }

    /// Clicks and passes the checks. The laser has the lists, but no light has gone out.
    fn studio_unlit(&mut self) -> Firing {
        self.click();
        assert_eq!(self.phase(), Phase::Checking);
        self.frames(8);
        let firing = self.engine.prepare(self.now).unwrap().unwrap();
        self.engine.progress(false, 0.0, 1);
        assert_eq!(self.engine.stop_request(self.now), None);
        firing
    }

    fn studio_lit(&mut self) -> Firing {
        let firing = self.studio_unlit();
        self.engine.progress(true, 0.1, 9);
        self.frame();
        assert_eq!(self.engine.stop_request(self.now), None);
        firing
    }

    /// A learned part, lying still in the field, armed and ready.
    fn ready() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let mut engine = Engine::new(dir.path().into(), true, now);
        engine.machine.connected = true;
        engine.camera = Some(Camera {
            map: Calibration::default(),
            scale: Some(1.0),
            grid: Vec::new(),
            axis: Some(7),
        });
        engine.handle(SHOTS, now);
        engine.load(design());
        let tag = TagPlacement {
            id: 0,
            corners: [(1.0, 1.0), (5.0, 1.0), (5.0, 5.0), (1.0, 5.0)]
                .map(|(x, y)| Point::new(x, y)),
        };
        let job = engine.job.as_mut().unwrap();
        job.learned(TagMap { tags: vec![tag] });
        let mut play = Self {
            engine,
            now,
            inputs: RESTING,
            axis: 7,
            fit: Some(lying(0.0)),
            view: CLEAR,
            _dir: dir,
        };
        play.arm();
        play
    }

    fn arm(&mut self) {
        self.frames(3);
        self.engine
            .handle(ClientMsg::Arm { ignore_door: false }, self.now);
        self.frames(20);
        assert_eq!(self.phase(), Phase::Ready);
    }

    fn phase(&self) -> Phase {
        self.engine.phase(self.now)
    }

    /// A frame, and the controller statuses that go with it.
    fn frame(&mut self) {
        self.now += FRAME;
        let sight = Sight {
            at: self.now,
            epoch: self.engine.epoch(),
            picture: (2028, 1520),
            tags: Vec::new(),
            fit: self.fit,
            activity: Some(self.view),
            is_reference: self.engine.wants_reference().is_some(),
        };
        self.engine.saw(sight, 10.0, self.now);
        self.status();
    }

    fn status(&mut self) {
        let status = self.reading();
        self.engine.inputs(&status, self.now);
    }

    fn reading(&self) -> Status {
        Status {
            state: 1,
            idle: 1,
            inputs: Inputs(self.inputs),
            outputs: 0,
            device_flags: 0,
            axis_flags: 0,
            axis: self.axis,
            cache: 0,
        }
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }

    fn pedal(&mut self, event: PedalEvent) {
        self.inputs = match event {
            PedalEvent::Pressed => PEDAL_DOWN,
            PedalEvent::Released => RESTING,
        };
        self.status();
        self.engine.pedal(event, self.now);
    }

    fn click(&mut self) {
        self.pedal(PedalEvent::Pressed);
        self.frame();
        self.pedal(PedalEvent::Released);
    }

    /// Clicks and passes the checks. The laser has the lists, but no light has gone out.
    fn unlit(&mut self) {
        self.click();
        assert_eq!(self.phase(), Phase::Checking);
        self.frames(8);
        let firing = self.engine.prepare(self.now).unwrap().unwrap();
        assert_eq!(firing.ends.len(), 1);
        self.engine.progress(false, 0.0, 1);
        assert_eq!(self.engine.stop_request(self.now), None);
    }

    fn lit(&mut self) {
        self.unlit();
        self.engine.progress(true, 0.0, 9);
        self.engine.progress(true, 0.1, 17);
        self.frame();
        assert_eq!(self.engine.stop_request(self.now), None);
    }

    fn stopped_by(&self, what: &str) {
        let by = self.engine.stop_request(self.now).unwrap_or_default();
        assert!(by.contains(what), "{what}: {by:?}");
    }
}

#[test]
fn a_clean_click_marks() {
    let mut p = Play::ready();
    p.lit();
    p.frames(30);
    assert_eq!(p.engine.stop_request(p.now), None);
}

#[test]
fn one_bad_frame_before_the_first_light_is_enough() {
    type Change = fn(&mut Play);
    let changes: [(&str, Change); 8] = [
        ("moving in", |p| p.view = HAND),
        ("moving in", |p| p.view = FINGER),
        ("moving in", |p| p.view = HIDDEN),
        ("part moving", |p| p.fit = None),
        ("part moving", |p| p.fit = Some(lying(0.6))),
        ("head", |p| p.axis += 1),
        ("door", |p| p.inputs = DOOR_OPEN),
        ("part moving", |p| p.fit.as_mut().unwrap().scale = 1.02),
    ];
    for (what, change) in changes {
        // While the picture is checked.
        let mut p = Play::ready();
        p.click();
        change(&mut p);
        p.frame();
        (p.view, p.fit, p.axis, p.inputs) = (CLEAR, Some(lying(0.0)), 7, RESTING);
        p.frames(9);
        let refused = p.engine.prepare(p.now).unwrap().unwrap_err();
        assert!(refused.contains(what), "{what}: {refused}");
        p.engine.not_started(&refused);
        assert_eq!(p.phase(), Phase::Disarmed);

        // After the checks, with the mirrors on their way.
        let mut p = Play::ready();
        p.unlit();
        change(&mut p);
        p.frame();
        p.stopped_by(what);
    }
}

#[test]
fn bright_marking_frames_do_not_halt_but_tag_loss_still_does() {
    // Active UV marking illuminates the camera frame; brightness changes must not abort marking.
    for view in [HAND, FINGER, HIDDEN] {
        let mut p = Play::ready();
        p.lit();
        p.view = view;
        p.frames(5);
        assert!(!p.engine.on_hold(p.now));
        assert_eq!(p.engine.stop_request(p.now), None);
    }

    // Losing AprilTags in Shots mode still halts the laser.
    let mut p = Play::ready();
    p.lit();
    p.fit = None;
    p.frames(9);
    p.stopped_by("sight");
}

#[test]
fn nothing_new_goes_out_after_one_bad_frame() {
    type Change = fn(&mut Play);
    let changes: [Change; 3] = [
        // At another height, which hardly moves the corners of the field.
        |p| p.fit.as_mut().unwrap().scale = 1.006,
        |p| p.fit = None,
        |p| p.fit = Some(lying(0.6)),
    ];
    for change in changes {
        let mut p = Play::ready();
        p.lit();
        assert!(!p.engine.on_hold(p.now));
        change(&mut p);
        p.frame();
        assert!(p.engine.on_hold(p.now));
        // One good frame, and it goes on.
        (p.view, p.fit) = (CLEAR, Some(lying(0.0)));
        p.frame();
        assert!(!p.engine.on_hold(p.now));
        assert_eq!(p.engine.stop_request(p.now), None);
    }

    // The video stalls.
    let mut p = Play::ready();
    p.lit();
    p.now += Duration::from_millis(450);
    assert!(p.engine.on_hold(p.now));
    p.now += Duration::from_millis(300);
    p.stopped_by("sight");
}

/// The lines of a list on hold must not hide what it waits for.
#[test]
fn a_list_on_hold_is_not_counted_as_marked() {
    let mut p = Play::ready();
    p.click();
    p.frames(8);
    let firing = p.engine.prepare(p.now).unwrap().unwrap();
    let mut lists = laser::records::marking(&firing.groups).unwrap();
    lists.insert(
        0,
        laser::records::moving(&[(Point::default(), 40_000)], false).unwrap(),
    );
    let mut sent = 0;
    let mut ask = |p: &mut Play, taken| {
        let status = p.reading();
        let next = supervise(&mut p.engine, &status, &lists, taken, &mut sent, p.now);
        (next.unwrap(), sent, format!("{:?}", p.engine.marks()))
    };
    assert_eq!(ask(&mut p, 1).0, Next::Go);
    let (next, sent, marks) = ask(&mut p, 2);
    assert_eq!((next, sent), (Next::Go, 2));

    p.fit = None;
    p.frame();
    assert_eq!(ask(&mut p, 3), (Next::Hold, 2, marks.clone()));
    p.fit = Some(lying(0.0));
    p.frame();
    let (next, sent, more) = ask(&mut p, 3);
    assert_eq!((next, sent), (Next::Go, 3));
    assert_ne!(more, marks);
}

/// Marks the calibration grid, dot by dot, on scrap that moves by `shift` pixels halfway and
/// as `slip` says, in millimetres, right after the last dot.
fn calibrate(shift: f64, watched: bool, slip: impl Fn(Point) -> Point) -> bool {
    let mut p = Play::ready();
    p.engine.camera = None;
    p.engine
        .handle(ClientMsg::Calibrate { ignore_door: false }, p.now);
    p.fit = None;
    p.frames(20);
    assert_eq!(p.phase(), Phase::Ready);
    p.click();
    p.frames(8);
    let firing = p.engine.prepare(p.now).unwrap().unwrap();
    let strokes = firing.groups[0].strokes.len();
    p.engine.progress(false, 0.0, 1);

    let map = Calibration::default();
    let spots: Vec<_> = vision::grid().map(|g| (g, map.to_picture(g))).collect();
    let moved = |p: Point, by: f64| Point::new(p.x + by, p.y);
    let mut shown: Vec<Point> = Vec::new();
    for dot in 1..=80 {
        p.engine
            .progress(true, dot as f32 / 81.0, strokes * dot / 80);
        if dot == 40 {
            shown.iter_mut().for_each(|s| *s = moved(*s, shift));
        }
        shown.push(spots[dot - 1].1);
        p.frame();
        if watched {
            assert!(p.engine.marking_dots());
            p.engine.glimpsed(shown.clone(), p.now);
        }
    }
    assert!(p.engine.marked(&firing, strokes, strokes, None, p.now));
    assert!(p.engine.measuring());
    p.frames(3);
    let slipped = |g: Point, at: Point| {
        let to = map.to_picture(slip(g));
        let from = map.to_picture(g);
        Point::new(at.x + to.x - from.x, at.y + to.y - from.y)
    };
    let after = spots.iter().zip(shown);
    let dots: Vec<_> = after.map(|(s, at)| (s.0, slipped(s.0, at))).collect();
    p.engine.measured(&dots, p.now, p.now);
    p.engine.camera.is_some()
}

#[test]
fn scrap_that_moves_gives_no_calibration() {
    let by = |x: f64, y: f64| move |g: Point| Point::new(g.x + x, g.y + y);
    assert!(calibrate(0.0, true, by(0.0, 0.0)));
    assert!(!calibrate(2.0, true, by(0.0, 0.0)));
    assert!(!calibrate(0.0, false, by(0.0, 0.0)));
    for x in [-8.0, 0.0, 8.0] {
        for y in [-8.0, 0.0, 8.0] {
            let still = (x, y) == (0.0, 0.0);
            assert_eq!(calibrate(0.0, true, by(x, y)), still, "{x} {y}");
        }
    }
    assert!(!calibrate(0.0, true, by(0.3, 0.0)));
    for degrees in [-0.35_f64, 0.35] {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let turned = |g: Point| Point::new(cos * g.x - sin * g.y, sin * g.x + cos * g.y);
        assert!(!calibrate(0.0, true, turned), "{degrees}");
    }
}

#[test]
fn a_late_start_is_called_off() {
    let mut p = Play::ready();
    p.unlit();
    p.now += Duration::from_millis(1000);
    p.stopped_by("delay");
}

#[test]
fn a_press_from_before_does_not_count() {
    let mut p = Play::ready();
    p.engine.handle(ClientMsg::Disarm, p.now);
    p.inputs = PEDAL_DOWN;
    p.frames(3);
    p.engine
        .handle(ClientMsg::Arm { ignore_door: false }, p.now);
    p.frames(20);
    assert_eq!(p.phase(), Phase::Ready);
    p.pedal(PedalEvent::Pressed);
    p.pedal(PedalEvent::Released);
    assert_eq!(p.phase(), Phase::Ready);
    p.frame();
    p.click();
    assert_eq!(p.phase(), Phase::Checking);
}

#[test]
fn a_rejected_request_leaves_nothing_armed() {
    let mut p = Play::ready();
    p.lit();
    let firing = Firing {
        name: "test".into(),
        groups: Vec::new(),
        studio: None,
        ends: vec![(0, 5)],
        ignore_door: false,
    };
    assert!(p.engine.marked(&firing, 5, 5, None, p.now));
    assert!(p.engine.live(p.now).armed);
    // The part is half marked, so this is refused.
    p.engine
        .handle(ClientMsg::Calibrate { ignore_door: false }, p.now);
    assert!(!p.engine.live(p.now).armed);
}

#[test]
fn arming_needs_the_part_and_a_prompt_picture() {
    let mut p = Play::ready();
    p.engine.handle(ClientMsg::Disarm, p.now);
    p.fit = None;
    p.frames(2);
    p.engine
        .handle(ClientMsg::Arm { ignore_door: false }, p.now);
    assert!(!p.engine.live(p.now).armed);
    p.fit = Some(lying(0.0));
    p.arm();
    p.engine
        .handle(ClientMsg::Arm { ignore_door: false }, p.now);
    assert!(matches!(p.engine.wants_reference(), Some(Wanted::Now(_))));
    // The video stalls, and whatever it shows afterwards is not the clear view.
    let late = Sight {
        at: p.now + Duration::from_secs(5),
        epoch: p.engine.epoch(),
        picture: (2028, 1520),
        tags: Vec::new(),
        fit: p.fit,
        activity: Some(HAND),
        is_reference: false,
    };
    p.engine.saw(late, 1.0, p.now + Duration::from_secs(5));
    assert!(!p.engine.live(p.now).armed);
}

#[test]
fn a_studio_click_marks_what_was_compiled_and_only_once() {
    let mut p = Play::studio();
    let compiled = p.engine.latest_compiled().unwrap();
    let firing = p.studio_lit();
    assert!(Arc::ptr_eq(firing.studio.as_ref().unwrap(), &compiled));
    assert!(firing.groups.is_empty() && !firing.ignore_door);
    p.frames(30);
    assert_eq!(p.engine.stop_request(p.now), None);
    assert!(p.engine.marked(&firing, 40, 40, None, p.now));
    assert!(!p.armed());
    assert_eq!(p.phase(), Phase::Disarmed);
    // The same marks again take another arming.
    p.frames(3);
    p.click();
    assert_eq!(p.phase(), Phase::Disarmed);
}

#[test]
fn arming_the_studio_needs_everything_in_place() {
    type Change = fn(&mut Play);
    let changes: [(&str, Change); 10] = [
        ("Calibrate", |p| p.engine.camera = None),
        ("not connected", |p| p.engine.machine.connected = false),
        ("door", |p| {
            p.inputs = DOOR_OPEN;
            p.frame();
        }),
        ("picture", |p| p.now += Duration::from_secs(2)),
        ("toolpath", Play::edit),
        ("nothing to mark", |p| {
            p.edit();
            let empty = toolpath(&p.engine.doc(), 0, true);
            p.engine.compiled(empty);
        }),
        ("nothing to mark", |p| {
            p.edit();
            let invalid = toolpath(&p.engine.doc(), 40, false);
            p.engine.compiled(invalid);
        }),
        // A slow compiler answers for the document before this one.
        ("toolpath", |p| {
            let old = toolpath(&p.engine.doc(), 40, true);
            p.edit();
            p.engine.compiled(old);
        }),
        ("Studio first", |p| p.engine.handle(SHOTS, p.now)),
        ("Inspect", |p| p.engine.fail("test".into())),
    ];
    for (what, change) in changes {
        let mut p = Play::studio();
        p.engine.handle(ClientMsg::Disarm, p.now);
        change(&mut p);
        p.engine.take_notices();
        p.arm_studio();
        assert!(!p.armed(), "{what}");
        let said = p.engine.take_notices();
        assert!(said.iter().any(|n| n.1.contains(what)), "{what}: {said:?}");
    }

    // Without the door switch only when the operator says so, and only this once.
    let mut p = Play::studio();
    p.engine.handle(ClientMsg::Disarm, p.now);
    p.inputs = DOOR_OPEN;
    p.frame();
    p.engine.handle(
        ClientMsg::ArmStudio {
            ignore_door: true,
            ignore_calibration: false,
        },
        p.now,
    );
    p.frames(20);
    assert_eq!(p.phase(), Phase::Ready);
    assert!(p.engine.live(p.now).door_ignored);
    p.edit();
    assert!(!p.engine.live(p.now).door_ignored);

    // Without camera calibration only when the operator explicitly bypasses it.
    let mut p = Play::studio();
    p.engine.handle(ClientMsg::Disarm, p.now);
    p.engine.camera = None;
    p.engine.take_notices();
    p.arm_studio();
    assert!(!p.armed());
    p.engine.take_notices();
    p.engine.handle(
        ClientMsg::ArmStudio {
            ignore_door: false,
            ignore_calibration: true,
        },
        p.now,
    );
    p.frames(20);
    assert_eq!(p.phase(), Phase::Ready);
    let said = p.engine.take_notices();
    assert!(
        said.iter()
            .any(|n| n.1.contains("Camera calibration bypassed")),
        "{said:?}"
    );
}

#[test]
fn each_mode_arms_only_its_own_work() {
    let mut p = Play::studio();
    p.engine
        .handle(ClientMsg::Arm { ignore_door: false }, p.now);
    assert!(!p.armed());

    // Switching disarms, both ways, and even without a change.
    for (mut p, mode) in [
        (Play::studio(), SHOTS),
        (Play::studio(), STUDIO),
        (Play::ready(), STUDIO),
        (Play::ready(), SHOTS),
    ] {
        p.engine.handle(mode, p.now);
        assert!(!p.armed());
        p.frames(3);
        p.click();
        assert!(!p.engine.busy());
    }
}

#[test]
fn any_edit_takes_the_consent_away() {
    // While ready.
    let mut p = Play::studio();
    p.edit();
    assert!(!p.armed());

    // With the pedal down. Compiled again in no time, it still takes a new arming.
    let mut p = Play::studio();
    p.pedal(PedalEvent::Pressed);
    p.edit();
    p.compile();
    p.frame();
    p.pedal(PedalEvent::Released);
    assert_eq!(p.phase(), Phase::Disarmed);

    // During the checks.
    let mut p = Play::studio();
    p.click();
    p.edit();
    p.compile();
    p.frames(8);
    let refused = p.engine.prepare(p.now).unwrap().unwrap_err();
    assert!(refused.contains("change to the document"), "{refused}");
    p.engine.not_started(&refused);
    assert!(!p.armed());

    // An import works through the same door.
    let mut p = Play::studio();
    let doc = Document::clone(&p.engine.doc());
    p.engine.update(doc, p.now).unwrap();
    assert!(!p.armed());

    // The shots too.
    let mut p = Play::ready();
    p.edit();
    assert!(!p.armed());
}

#[test]
fn a_document_cannot_change_under_the_laser() {
    let mut p = Play::studio();
    p.studio_lit();
    let before = p.engine.doc();
    p.edit();
    let after = p.engine.doc();
    // Browsers hear about it again, since it is not what they show.
    assert!(!Arc::ptr_eq(&before, &after));
    assert_eq!(before, after);
    p.frame();
    assert_eq!(p.engine.stop_request(p.now), None);
    p.engine.handle(SHOTS, p.now);
    assert_eq!(p.engine.workspace(), WorkspaceMode::Studio);
}

#[test]
fn one_bad_frame_before_the_first_studio_light_is_enough() {
    type Change = fn(&mut Play);
    let changes: [(&str, Change); 5] = [
        ("moving in", |p| p.view = HAND),
        ("moving in", |p| p.view = FINGER),
        ("moving in", |p| p.view = HIDDEN),
        ("head", |p| p.axis += 1),
        ("door", |p| p.inputs = DOOR_OPEN),
    ];
    for (what, change) in changes {
        let mut p = Play::studio();
        p.click();
        change(&mut p);
        p.frame();
        (p.view, p.axis, p.inputs) = (CLEAR, 7, RESTING);
        p.frames(9);
        let refused = p.engine.prepare(p.now).unwrap().unwrap_err();
        assert!(refused.contains(what), "{what}: {refused}");

        let mut p = Play::studio();
        p.studio_unlit();
        change(&mut p);
        p.frame();
        p.stopped_by(what);
    }
    let mut p = Play::studio();
    p.studio_unlit();
    p.now += Duration::from_millis(1000);
    p.stopped_by("delay");
}

#[test]
fn studio_marking_is_watched_throughout() {
    // Bright UV ablation frames must not falsely abort active Studio marking.
    for view in [HAND, FINGER, HIDDEN] {
        let mut p = Play::studio();
        p.studio_lit();
        p.view = view;
        p.frames(5);
        assert!(!p.engine.on_hold(p.now));
        assert_eq!(p.engine.stop_request(p.now), None);
    }

    type Change = fn(&mut Play);
    let changes: [(&str, Change); 3] = [
        ("head", |p| p.axis += 1),
        ("door", |p| p.inputs = DOOR_OPEN),
        ("stop button", |p| p.engine.handle(ClientMsg::Stop, p.now)),
    ];
    for (what, change) in changes {
        let mut p = Play::studio();
        p.studio_lit();
        change(&mut p);
        p.status();
        p.stopped_by(what);
    }

    // The video stalls.
    let mut p = Play::studio();
    p.studio_lit();
    p.now += Duration::from_millis(450);
    assert!(p.engine.on_hold(p.now));
    p.now += Duration::from_millis(300);
    p.stopped_by("sight");
}

#[test]
fn an_interrupted_studio_run_waits_for_inspection() {
    let mut p = Play::studio();
    let firing = p.studio_lit();
    let why = Fault::Stopped("the door".into());
    p.engine.marked(&firing, 8, 17, Some(&why), p.now);
    let Phase::Fault { id, .. } = p.phase() else {
        panic!("no fault");
    };
    p.arm_studio();
    assert!(!p.armed());
    // The document can be worked on meanwhile, and that clears nothing.
    let version = p.engine.doc().version;
    p.edit();
    assert_eq!(p.engine.doc().version, version + 1);
    assert!(matches!(p.phase(), Phase::Fault { .. }));
    p.engine.settled(id);
    p.compile();
    p.frame();
    p.arm_studio();
    assert!(p.armed());
}

#[test]
fn every_studio_run_is_recorded_once() {
    for (why, outcome) in [
        (None, "completed"),
        (Some(Fault::Stopped("the pedal".into())), "stopped"),
        (Some(Fault::Timeout), "fault"),
    ] {
        let mut p = Play::studio();
        let version = p.engine.doc().version;
        let firing = p.studio_lit();
        p.frames(10);
        assert!(p.engine.take_runs().is_empty());
        p.engine.marked(&firing, 40, 40, why.as_ref(), p.now);
        let runs = p.engine.take_runs();
        let [run] = &runs[..] else {
            panic!("{runs:?}");
        };
        assert_eq!((run.outcome.as_str(), run.doc_version), (outcome, version));
        assert_eq!((run.passes, run.strokes, run.polylines), (1, 0, 10));
        assert!((run.elapsed_seconds - 1.1).abs() < 1e-6, "{run:?}");
        assert_eq!(run.detail, why.map(|w| w.to_string()));
        assert!(p.engine.take_runs().is_empty());
    }
    // Shots keep their own records.
    let mut p = Play::ready();
    p.lit();
    let firing = Firing {
        name: "test".into(),
        groups: Vec::new(),
        studio: None,
        ends: vec![(0, 5)],
        ignore_door: false,
    };
    p.engine.marked(&firing, 5, 5, None, p.now);
    assert!(p.engine.take_runs().is_empty());
}

/// Dark lists, like those of a pause, neither count as light nor as marks.
#[test]
fn dark_lists_leave_the_marks_alone() {
    let mut p = Play::studio();
    p.studio_unlit();
    let none = format!("{:?}", p.engine.marks());
    p.engine.progress(false, 0.1, 9);
    assert_eq!(format!("{:?}", p.engine.marks()), none);
    // Still before the first light, so one bad frame ends it.
    p.view = HAND;
    p.frame();
    p.stopped_by("moving in");
}

fn frame(x: f64) -> ClientMsg {
    ClientMsg::Frame {
        polygon: vec![
            Point::new(x, 2.0),
            Point::new(9.0, 2.0),
            Point::new(9.0, 4.0),
        ],
        polygons: Vec::new(),
    }
}

#[test]
fn framing_only_moves_the_pointer() {
    let framing = |p: &mut Play| match p.engine.task(p.now) {
        Task::Point(outlines) => Some(outlines),
        _ => None,
    };
    let mut p = Play::studio();
    // From armed, it disarms.
    p.engine.handle(frame(5.0), p.now);
    assert!(!p.armed() && p.engine.live(p.now).framing);
    // Right and down on the bed is towards -y and -x for the laser.
    assert_eq!(framing(&mut p).unwrap()[0][0], Point::new(-2.0, -5.0));
    // The pedal does nothing.
    p.frames(3);
    p.click();
    assert!(!p.engine.busy());
    assert!(framing(&mut p).is_some());

    // Multi-box framing converts every box to galvo coordinates and rejects any box out of field.
    let mut multi = Play::studio();
    let boxes = vec![
        vec![
            Point::new(-10.0, -5.0),
            Point::new(-2.0, -5.0),
            Point::new(-2.0, 0.0),
            Point::new(-10.0, 0.0),
        ],
        vec![
            Point::new(4.0, 2.0),
            Point::new(12.0, 2.0),
            Point::new(12.0, 6.0),
            Point::new(4.0, 6.0),
        ],
    ];
    multi
        .engine
        .handle(ClientMsg::frame_polygons(boxes), multi.now);
    assert!(!multi.armed() && multi.engine.live(multi.now).framing);
    let traced = framing(&mut multi).unwrap();
    assert_eq!(traced.len(), 2);
    assert_eq!(traced[0][0], Point::new(5.0, 10.0));
    assert_eq!(traced[1][0], Point::new(-2.0, -4.0));

    let mut bad_multi = Play::studio();
    bad_multi.engine.handle(
        ClientMsg::frame_polygons(vec![
            vec![Point::new(-5.0, -5.0), Point::new(0.0, 0.0)],
            vec![Point::new(34.6, 0.0), Point::new(10.0, 0.0)],
        ]),
        bad_multi.now,
    );
    assert!(!bad_multi.engine.live(bad_multi.now).framing);

    let empty = ClientMsg::frame_stop();
    type End = (&'static str, ClientMsg);
    let ends: [End; 5] = [
        ("empty", empty.clone()),
        ("stop", ClientMsg::Stop),
        ("disarm", ClientMsg::Disarm),
        ("mode", SHOTS),
        (
            "arm",
            ClientMsg::ArmStudio {
                ignore_door: false,
                ignore_calibration: false,
            },
        ),
    ];
    for (what, end) in ends {
        let mut p = Play::studio();
        p.engine.handle(frame(5.0), p.now);
        p.engine.handle(end, p.now);
        assert!(!p.engine.live(p.now).framing, "{what}");
        assert_eq!(p.armed(), what == "arm");
        assert_eq!(framing(&mut p).is_some(), what == "arm");
    }

    // Stopping the pointer does not disarm.
    let mut p = Play::studio();
    p.engine.handle(empty, p.now);
    assert!(p.armed());

    for (x, connected) in [(-34.6, true), (f64::NAN, true), (5.0, false)] {
        let mut p = Play::studio();
        p.engine.machine.connected = connected;
        p.engine.handle(frame(x), p.now);
        assert!(!p.engine.live(p.now).framing, "{x} {connected}");
    }

    let mut p = Play::studio();
    p.engine.handle(frame(5.0), p.now);
    p.now += Duration::from_secs(21 * 60);
    assert!(framing(&mut p).is_none());
}

#[test]
fn the_document_keeps_its_versions_and_its_shape() {
    let mut p = Play::studio();
    let mut doc = Document::clone(&p.engine.doc());
    // Browsers count on by themselves.
    doc.version += 1;
    let version = doc.version;
    let ours = p.engine.update(doc.clone(), p.now).unwrap();
    assert_eq!(ours.version, version);
    // An old number, or a silly one, is replaced.
    let ours = p.engine.update(doc.clone(), p.now).unwrap();
    assert_eq!(ours.version, version + 1);
    doc.version = u64::MAX;
    let ours = p.engine.update(doc.clone(), p.now).unwrap();
    assert!(ours.version > version + 1 && ours.version < version + 2000);
    // A group within itself never gets in.
    doc.objects.push(SceneObject {
        id: 500,
        name: "loop".into(),
        parent: Some(500),
        visible: true,
        locked: false,
        order: 0,
        transform: Transform2D::default(),
        kind: ObjectKind::Group,
        op: OpBinding::ByColor,
        swatch_color: None,
    });
    assert!(p.engine.update(doc.clone(), p.now).is_err());
    assert!(p.engine.doc().objects.is_empty());
    doc.objects[0].parent = None;
    assert_eq!(p.engine.update(doc, p.now).unwrap().next_id, 501);
}

#[test]
fn an_unusable_workspace_is_put_aside() {
    let looped = r#"{"mode":"Shots","doc":"#;
    for text in ["{ half", looped] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("workspace.json"), text).unwrap();
        let mut e = Engine::new(dir.path().into(), true, Instant::now());
        e.restore();
        assert_eq!(e.doc().objects.len(), 0);
        assert!(e.take_notices().iter().any(|n| n.0 == Level::Danger));
        let mut files = std::fs::read_dir(dir.path()).unwrap();
        let kept = files.next().unwrap().unwrap().path();
        assert_ne!(kept.file_name().unwrap(), "workspace.json");
        assert_eq!(std::fs::read_to_string(kept).unwrap(), text);
    }
}

#[test]
fn an_unreadable_job_is_kept_until_someone_has_looked() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("job.json"), "{ half").unwrap();
    for _ in 0..2 {
        let mut e = Engine::new(dir.path().into(), true, Instant::now());
        assert!(e.restore().is_none());
        assert!(matches!(e.phase(Instant::now()), Phase::Fault { .. }));
        e.load(design());
        assert!(e.job.is_none());
    }
    let mut e = Engine::new(dir.path().into(), true, Instant::now());
    e.restore();
    let Phase::Fault { id, .. } = e.phase(Instant::now()) else {
        panic!("no fault");
    };
    assert!(e.accounted_for());
    e.settled(id);
    e.load(design());
    assert!(e.job.is_some());
    let kept = std::fs::read_dir(dir.path()).unwrap().filter(|f| {
        let path = f.as_ref().unwrap().path();
        std::fs::read_to_string(path).is_ok_and(|text| text == "{ half")
    });
    assert_eq!(kept.count(), 1);
}

#[test]
fn head_z_telemetry_tracks_axis_and_clears_on_disconnect() {
    let mut play = Play::studio();
    let live = play.engine.live(play.now);
    assert_eq!(live.machine.head_z, Some(7));
    assert_eq!(live.machine.calibrated_z, Some(7));

    play.axis = 173_264;
    play.frame();
    let moved = play.engine.live(play.now);
    assert_eq!(moved.machine.head_z, Some(173_264));
    assert_eq!(moved.machine.calibrated_z, Some(7));

    play.engine.disconnected("usb dropped".into());
    let off = play.engine.live(play.now);
    assert_eq!(off.machine.head_z, None);
    assert_eq!(off.machine.calibrated_z, Some(7));
}

#[test]
fn red_pointer_calibration_saves_camera_even_with_door_open() {
    let mut play = Play::studio();
    play.engine.camera = None;
    play.inputs = DOOR_OPEN;
    play.frame();
    assert_eq!(
        play.engine.live(play.now).calibration,
        shared::Calibration::Missing
    );

    // Start red-pointer calibration with door open — UV never fires so door does not block.
    play.engine.handle(ClientMsg::CalibratePointer, play.now);
    assert!(matches!(play.engine.task(play.now), Task::CalibratePointer));
    assert_eq!(
        play.engine.live(play.now).calibration,
        shared::Calibration::Running
    );

    // Progress updates show up in phase reason.
    play.engine.pointer_cal_progress(0.4, 10, 25);
    assert!(matches!(
        play.phase(),
        Phase::Settle { ref reason } if reason.contains("40%") && reason.contains("10/25")
    ));

    // Synthesize 25 galvo -> picture pairs from the known calibration map.
    let reference = Calibration::default();
    let coords = [-30.0, -15.0, 0.0, 15.0, 30.0];
    let mut pairs = Vec::new();
    for y in coords {
        for x in coords {
            let g = Point::new(x, y);
            pairs.push((g, reference.to_picture(g)));
        }
    }
    play.engine
        .pointer_calibrated(pairs, Some(173_264), play.now);

    let live = play.engine.live(play.now);
    assert_eq!(live.calibration, shared::Calibration::Done);
    assert_eq!(live.machine.calibrated_z, Some(173_264));
    assert!(!matches!(
        play.engine.task(play.now),
        Task::CalibratePointer
    ));

    // Can also be cancelled cleanly via Disarm.
    play.frame();
    play.engine.handle(ClientMsg::CalibratePointer, play.now);
    assert!(matches!(play.engine.task(play.now), Task::CalibratePointer));
    play.engine.handle(ClientMsg::Disarm, play.now);
    assert!(!matches!(
        play.engine.task(play.now),
        Task::CalibratePointer
    ));
}

#[test]
fn commanded_z_move_unlocks_and_relocks_axis_guard() {
    let mut p = Play::studio();
    p.studio_lit();
    assert_eq!(p.engine.stop_request(p.now), None);

    // Commanded Z move down by 200 pulses (+200 axis counter) must NOT cancel the run.
    p.engine.begin_z_move();
    p.axis += 200;
    p.status();
    assert_eq!(p.engine.stop_request(p.now), None);

    // Re-lock at the new axis height: staying at the new height keeps running.
    let new_axis = p.axis;
    p.engine.end_z_move(new_axis);
    p.status();
    assert_eq!(p.engine.stop_request(p.now), None);

    // Uncommanded head drift after re-locking MUST immediately cancel the run.
    p.axis += 1;
    p.status();
    p.stopped_by("head");
}

#[test]
fn bed_orientation_disarms_invalidates_and_rotates_framing() {
    let mut p = Play::studio();
    assert!(p.armed());
    assert!(p.engine.uncompiled().is_none());

    let rot90 = shared::BedOrientation::default().rotate_cw();
    p.engine
        .handle(ClientMsg::SetBedOrientation { orientation: rot90 }, p.now);
    assert!(!p.armed());
    assert_eq!(p.engine.orientation(), rot90);
    assert_eq!(p.engine.live(p.now).bed_orientation, rot90);
    // Changing orientation invalidates compiled output until recompiled for the new orientation.
    let (_, needed_orient) = p.engine.uncompiled().unwrap();
    assert_eq!(needed_orient, rot90);
    // Stale compilation under old orientation is ignored.
    let stale = toolpath(&p.engine.doc(), 40, true);
    p.engine.compiled(stale);
    assert!(p.engine.uncompiled().is_some());
    // Compiling for the new orientation succeeds.
    p.compile();
    assert!(p.engine.uncompiled().is_none());

    // Red-pointer framing maps bed coordinates through the active orientation.
    p.engine.handle(
        ClientMsg::frame_polygons(vec![vec![Point::new(10.0, 0.0), Point::new(0.0, 5.0)]]),
        p.now,
    );
    let Task::Point(polys) = p.engine.task(p.now) else {
        panic!("expected Task::Point");
    };
    assert_eq!(polys[0][0], rot90.bed_to_galvo(Point::new(10.0, 0.0)));
    assert_eq!(polys[0][1], rot90.bed_to_galvo(Point::new(0.0, 5.0)));
}
