//! The whole service against the pretend workbench, from calibration to a finished part.

use crate::config::Config;
use crate::exif::tests::photo;
use crate::handlers::websocket::handle;
use crate::studio::Compiled;
use crate::{build_app, build_preview_app, lock, start, AppState};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use laser::records::Stroke;
use shared::{
    galvo_to_bed, Bench, Calibration, ClientMsg, Document, ImportResponse, ObjectKind, OpKind,
    Phase, Point, ProjectSummary, RunRecord, ShotStatus, TestGridRequest, ToolpathPreview,
    WorkspaceMode,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;

/// A code-like block, a long title that needs a turn, and scattered dots.
fn design() -> String {
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="120mm" height="80mm" viewBox="0 0 120 80">
<g id="reference"><rect width="120" height="80"/></g><g id="pattern">"#,
    );
    for i in 0..12 {
        for j in 0..8 {
            let (x, y) = (5 + 10 * i, 5 + 10 * j);
            svg += &format!(r#"<circle cx="{x}" cy="{y}" r="0.6"/>"#);
        }
    }
    svg += r#"</g><g id="engrave"><path d="M88 28H94V34H88ZM96 30H100V38H96Z"/><path d="M12 47H82V49H12Z"/></g></svg>"#;
    svg
}

fn config(dir: &std::path::Path) -> Config {
    Config {
        host: String::new(),
        port: 0,
        preview_port: None,
        data: dir.into(),
        state: dir.join("laser"),
    }
}

struct Bed(Arc<AppState>);

impl Bed {
    fn send(&self, message: ClientMsg) {
        lock(&self.0.engine).handle(message, Instant::now());
    }

    /// Switches the workbench over too, like a browser does.
    async fn show(&self, mode: WorkspaceMode) {
        handle(&self.0, ClientMsg::SetMode { mode }).await;
    }

    async fn request(&self, request: Request<Body>) -> (StatusCode, Vec<u8>) {
        let answer = build_app(self.0.clone()).oneshot(request).await.unwrap();
        let status = answer.status();
        let body = axum::body::to_bytes(answer.into_body(), 1 << 24).await;
        (status, body.unwrap().to_vec())
    }

    async fn post(&self, path: &str, body: impl Into<Body>) -> (StatusCode, Vec<u8>) {
        self.request(Request::post(path).body(body.into()).unwrap())
            .await
    }

    async fn get(&self, path: &str) -> (StatusCode, Vec<u8>) {
        self.request(Request::get(path).body(Body::empty()).unwrap())
            .await
    }

    /// The toolpath of the current document.
    async fn compiled(&self) -> Arc<Compiled> {
        let give_up = Instant::now() + Duration::from_secs(20);
        loop {
            let (version, compiled) = {
                let e = lock(&self.0.engine);
                (e.doc().version, e.latest_compiled())
            };
            if let Some(compiled) = compiled.filter(|c| c.version == version) {
                return compiled;
            }
            assert!(Instant::now() < give_up, "no toolpath");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn phase(&self) -> Phase {
        lock(&self.0.engine).phase(Instant::now())
    }

    fn set(&self, change: impl FnOnce(&mut Bench)) {
        let bench = self.0.bench.as_ref().unwrap();
        let mut state = bench.state();
        change(&mut state);
        bench.set(state);
    }

    fn said(&self) -> Vec<(shared::Level, String)> {
        lock(&self.0.engine).take_notices()
    }

    async fn until(&self, what: &str, done: impl Fn(&Phase) -> bool) -> Phase {
        let give_up = Instant::now() + Duration::from_secs(25);
        loop {
            let phase = self.phase();
            if done(&phase) {
                return phase;
            }
            assert!(
                Instant::now() < give_up,
                "waiting for {what}, still {phase:?}, {:?}",
                self.said()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Waits briefly for the laser thread to remove `laser/unconfirmed.json`, which happens
    /// right after `Engine::marked` transitions the phase to `Disarmed`.
    async fn settled(&self, dir: &std::path::Path) {
        let pending = dir.join("laser/unconfirmed.json");
        let give_up = Instant::now() + Duration::from_secs(5);
        while pending.exists() {
            assert!(
                Instant::now() < give_up,
                "laser/unconfirmed.json was never settled"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn click(&self) {
        // The pedal has to be seen up first.
        tokio::time::sleep(Duration::from_millis(150)).await;
        self.set(|b| b.pedal_down = true);
        tokio::time::sleep(Duration::from_millis(150)).await;
        self.set(|b| b.pedal_down = false);
    }

    fn marks(&self) -> Vec<Stroke> {
        lock(&self.0.bench.as_ref().unwrap().scene).marks_on_face()
    }

    fn load(&self) {
        let design = self.0.designs.load("test").unwrap();
        self.0.bench.as_ref().unwrap().place(&design);
        lock(&self.0.engine).load(design);
    }

    /// Follows the guidance like an operator would, a little sloppily.
    async fn place(&self) {
        let mut before = [f64::INFINITY; 3];
        let give_up = Instant::now() + Duration::from_secs(25);
        while Instant::now() < give_up {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let guidance = lock(&self.0.engine).live(Instant::now()).guidance;
            let Some(g) = guidance else {
                continue;
            };
            if g.fits {
                return;
            }
            // The last move has to be in the picture before the next one.
            let now = [g.right, g.down, g.turn * 100.0];
            if now.iter().zip(before).all(|(a, b)| (a - b).abs() < 0.3) {
                continue;
            }
            before = now;
            self.set(|b| {
                if g.turn == 0.0 {
                    b.centre.x -= g.down * 1.05 - 0.7;
                    b.centre.y -= g.right * 1.05 + 0.5;
                } else {
                    b.angle += g.turn + 0.01;
                }
            });
        }
        panic!("could not place the part, {:?}", self.phase());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_face_lands_where_the_design_says() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    bed.show(WorkspaceMode::Shots).await;
    bed.0.designs.add("test", &design()).unwrap();

    // Nothing arms before the camera is calibrated.
    bed.load();
    bed.send(ClientMsg::Arm { ignore_door: false });
    assert_eq!(bed.phase(), Phase::Disarmed);

    // The dots go on the bed with the part out of the way.
    bed.set(|b| b.centre = Point::new(-140.0, 0.0));
    bed.send(ClientMsg::Calibrate { ignore_door: false });
    bed.until("calibration to be ready", |p| *p == Phase::Ready)
        .await;
    bed.click().await;
    bed.until("calibration", |p| *p == Phase::Disarmed).await;
    let live = lock(&bed.0.engine).live(Instant::now());
    assert_eq!(live.calibration, Calibration::Done);
    lock(&bed.0.bench.as_ref().unwrap().scene).clear_marks();

    // Slide it around, which measures the lens where the tags are.
    for (x, y, angle) in [
        (0.0, 0.0, 0.0),
        (40.0, 0.0, 0.5),
        (-60.0, 10.0, -0.5),
        (0.0, 90.0, 0.3),
        (10.0, -80.0, -0.3),
        (-60.0, 90.0, 0.0),
        (-50.0, -80.0, 0.6),
        (40.0, 60.0, -0.6),
        (30.0, -50.0, 0.2),
        (-90.0, 0.0, 0.1),
    ] {
        bed.set(|b| {
            b.centre = Point::new(x, y);
            b.angle = angle;
        });
        tokio::time::sleep(Duration::from_millis(450)).await;
    }
    let views = lock(&bed.0.engine).live(Instant::now()).views;
    assert!(views >= shared::VIEWS_WANTED, "{views} views");

    // Show it the face.
    bed.set(|b| {
        b.centre = Point::new(-10.0, 5.0);
        b.angle = 0.06;
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let face_corners = lock(&bed.0.bench.as_ref().unwrap().scene).face_corners();
    let tags = lock(&bed.0.engine).live(Instant::now()).tags;
    bed.send(ClientMsg::LearnTags { face_corners, tags });
    tokio::time::sleep(Duration::from_millis(400)).await;
    bed.send(ClientMsg::Arm { ignore_door: false });

    // A hand, an open door and a moving part all hold it back.
    bed.place().await;
    bed.until("ready", |p| *p == Phase::Ready).await;
    bed.set(|b| b.hand = true);
    bed.until("the hand to be noticed", |p| {
        matches!(p, Phase::Settle { .. })
    })
    .await;
    bed.set(|b| {
        b.hand = false;
        b.door_open = true;
    });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(matches!(bed.phase(), Phase::Settle { reason } if reason.contains("door")));
    bed.click().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(bed.marks().is_empty());
    bed.set(|b| b.door_open = false);

    for _ in 0..12 {
        if bed.phase() == Phase::Finished {
            break;
        }
        bed.place().await;
        bed.until("ready", |p| *p == Phase::Ready).await;
        bed.click().await;
        bed.until("checking", |p| *p == Phase::Checking).await;
        bed.until("the shot to end", |p| {
            !matches!(p, Phase::Checking | Phase::Marking { .. })
        })
        .await;
    }
    assert_eq!(bed.phase(), Phase::Finished);

    let engine = lock(&bed.0.engine);
    let job = engine.job.as_ref().unwrap();
    let covered = job.describe().covered;
    let wanted: Vec<Stroke> = (0u32..)
        .zip(&job.design.items)
        .filter(|(i, _)| !covered.contains(i))
        .flat_map(|(_, item)| art::hatch::lines(item))
        .collect();
    drop(engine);
    let marks = bed.marks();
    let error = |m: &Stroke| {
        wanted
            .iter()
            .map(|w| m.from.distance(w.from).max(m.to.distance(w.to)))
            .fold(f64::MAX, f64::min)
    };
    // Lines over 30 mm are cut into pieces, so only compare those that are not.
    let whole: Vec<_> = marks
        .iter()
        .filter(|m| m.from.distance(m.to) < 25.0)
        .collect();
    let worst = whole.iter().map(|m| error(m)).fold(0.0, f64::max);
    println!("{} marks, worst error {worst:.3} mm", marks.len());
    assert_eq!(marks.len(), wanted.len(), "every line once");
    assert!(worst < 0.2, "{worst}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_shot_waits_for_inspection_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    bed.set(|b| b.centre = Point::new(-140.0, 0.0));
    bed.send(ClientMsg::Calibrate { ignore_door: false });
    bed.until("ready", |p| *p == Phase::Ready).await;
    bed.click().await;
    bed.until("marking", |p| matches!(p, Phase::Marking { .. }))
        .await;
    bed.click().await;
    bed.until("the fault", |p| matches!(p, Phase::Fault { .. }))
        .await;
    assert!(bed.0.bench.as_ref().unwrap().board.lock().at_rest);
    // Neither arming nor the pedal does anything now.
    bed.send(ClientMsg::Calibrate { ignore_door: false });
    bed.click().await;
    assert!(matches!(bed.phase(), Phase::Fault { .. }));
    let pending = dir.path().join("laser/unconfirmed.json");
    assert!(pending.exists());
    // An answer to some other fault clears nothing.
    bed.send(ClientMsg::Inspected { fault: 99 });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(pending.exists());
    let Phase::Fault { id: fault, .. } = bed.phase() else {
        panic!("the fault is gone");
    };
    bed.send(ClientMsg::Inspected { fault });
    bed.until("the fault to clear", |p| *p == Phase::Idle).await;
    assert!(!pending.exists());
}

/// Presses that must not fire, tried on the calibration grid because it needs no part.
#[tokio::test(flavor = "multi_thread")]
async fn a_press_is_only_good_while_everything_stays_ready() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    let marks = || {
        lock(&bed.0.bench.as_ref().unwrap().scene)
            .marks_on_bed()
            .len()
    };
    let pause = |ms| tokio::time::sleep(Duration::from_millis(ms));
    let calibrate = ClientMsg::Calibrate { ignore_door: false };
    bed.set(|b| b.centre = Point::new(-140.0, 0.0));

    // Held down since before it was ready.
    bed.set(|b| b.pedal_down = true);
    pause(300).await;
    bed.send(calibrate.clone());
    pause(1500).await;
    bed.set(|b| b.pedal_down = false);
    pause(300).await;
    assert!(!lock(&bed.0.engine).busy());

    // The door opens and closes during the press.
    bed.until("ready", |p| *p == Phase::Ready).await;
    bed.set(|b| b.pedal_down = true);
    pause(200).await;
    bed.set(|b| b.door_open = true);
    pause(300).await;
    bed.set(|b| b.door_open = false);
    pause(300).await;
    bed.set(|b| b.pedal_down = false);
    pause(300).await;
    assert!(!lock(&bed.0.engine).busy());

    // Stop between the click and the first mark.
    bed.until("ready", |p| *p == Phase::Ready).await;
    bed.click().await;
    bed.until("checking", |p| *p == Phase::Checking).await;
    bed.send(ClientMsg::Stop);
    bed.until("idle", |p| *p == Phase::Idle).await;

    // The connection drops between the click and the first mark.
    bed.send(calibrate);
    bed.until("ready", |p| *p == Phase::Ready).await;
    bed.click().await;
    bed.until("checking", |p| *p == Phase::Checking).await;
    lock(&bed.0.engine).disconnected("unplugged".into());
    pause(1500).await;
    assert!(!lock(&bed.0.engine).live(Instant::now()).armed);
    assert_eq!(marks(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_tap_calls_it_off() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    bed.set(|b| b.centre = Point::new(-140.0, 0.0));
    tokio::time::sleep(Duration::from_millis(300)).await;

    bed.send(ClientMsg::Calibrate { ignore_door: true });
    bed.until("ready", |p| *p == Phase::Ready).await;
    bed.click().await;
    bed.until("checking", |p| *p == Phase::Checking).await;
    bed.click().await;
    bed.until("the end of it", |p| *p == Phase::Idle).await;
    assert!(!lock(&bed.0.engine).live(Instant::now()).armed);
}

#[tokio::test(flavor = "multi_thread")]
async fn web_routes() {
    let dir = tempfile::tempdir().unwrap();
    let state = start(&config(dir.path()), true).unwrap();
    let call = |request: Request<Body>| build_app(state.clone()).oneshot(request);
    let get = |path: &str| Request::get(path).body(Body::empty()).unwrap();

    let health = call(get("/api/health")).await.unwrap();
    let body = axum::body::to_bytes(health.into_body(), 1000)
        .await
        .unwrap();
    let health: shared::HealthResponse = serde_json::from_slice(&body).unwrap();
    assert_eq!(health.status, "ok");
    assert_eq!(health.version, shared::BUILD_VERSION);
    assert_eq!(health.git_hash, shared::BUILD_GIT_HASH);
    assert_eq!(
        call(get("/any/page")).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        call(get("/api/art")).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    let upload = |name: &str, body: String| {
        Request::post(format!("/api/designs/{name}"))
            .body(Body::from(body))
            .unwrap()
    };
    let status = |r: axum::response::Response| r.status();
    assert_eq!(
        status(call(upload("a", design())).await.unwrap()),
        StatusCode::CREATED
    );
    for (name, body) in [("a", design()), ("b", "junk".into()), ("..%2Fb", design())] {
        let refused = call(upload(name, body)).await.unwrap();
        assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY, "{name}");
    }

    for (origin, allowed) in [
        ("http://omni-pi.local:3000", true),
        ("https://proxy.example", true),
        ("http://elsewhere.example", false),
        ("null", false),
    ] {
        let request = Request::get("/api/health")
            .header("host", "omni-pi.local:3000")
            .header("x-forwarded-host", "proxy.example")
            .header("origin", origin)
            .body(Body::empty())
            .unwrap();
        let status = call(request).await.unwrap().status();
        assert_eq!(status != StatusCode::FORBIDDEN, allowed, "{origin}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn progress_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    bed.0.designs.add("test", &design()).unwrap();
    bed.load();
    let first = lock(&bed.0.engine).job.as_ref().unwrap().describe().shots[0].id;
    bed.send(ClientMsg::Skip { shot: first });
    let again = {
        let mut engine = crate::engine::Engine::new(dir.path().into(), true, Instant::now());
        let saved = engine.restore().unwrap();
        engine.resume(bed.0.designs.load("test").unwrap(), saved);
        engine.job.unwrap().describe()
    };
    let shot = again.shots.iter().find(|s| s.id == first).unwrap();
    assert_eq!(shot.status, ShotStatus::Skipped);
}

/// A black square to fill, a green line to score, both within 20 mm.
const ARTWORK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="10mm" viewBox="0 0 20 10">
<rect x="1" y="1" width="6" height="6" fill="#000000"/>
<path d="M10 2L18 2L18 8" fill="none" stroke="#00b446" stroke-width="0.2"/></svg>"##;

/// From an uploaded drawing to marks on scrap, over the same routes a browser uses.
#[tokio::test(flavor = "multi_thread")]
async fn a_drawing_becomes_marks_where_it_was_put() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    let arm = ClientMsg::ArmStudio {
        ignore_door: false,
        ignore_calibration: false,
    };
    let all_marks = || {
        let board = &bed.0.bench.as_ref().unwrap().board;
        board.lock().marks.clone()
    };

    let (status, body) = bed
        .post("/api/studio/import-svg?name=Two%20things", ARTWORK)
        .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let added: ImportResponse = serde_json::from_slice(&body).unwrap();
    assert!(!added.added_ids.is_empty(), "{:?}", added.warnings);
    let live = lock(&bed.0.engine).live(Instant::now());
    assert_eq!(added.doc.version, live.studio_doc_version);
    assert_eq!(live.mode, WorkspaceMode::Studio);
    let compiled = bed.compiled().await;
    assert_eq!(compiled.refusal(), None, "{:?}", compiled.preview);
    let (_, body) = bed.get("/api/studio/preview").await;
    let preview: ToolpathPreview = serde_json::from_slice(&body).unwrap();
    assert!(preview.valid_to_arm && preview.doc_version == compiled.version);
    assert_eq!(preview.passes.len(), compiled.preview.passes.len());
    assert_eq!(bed.phase(), Phase::Disarmed);

    // Nothing arms before the camera is calibrated, which works on the same scrap.
    bed.send(arm.clone());
    assert!(!lock(&bed.0.engine).live(Instant::now()).armed);
    bed.send(ClientMsg::Calibrate { ignore_door: false });
    bed.until("calibration to be ready", |p| *p == Phase::Ready)
        .await;
    bed.click().await;
    bed.until("calibration", |p| *p == Phase::Disarmed).await;
    let dots = all_marks().len();
    assert!(dots > 1000 && bed.marks().len() == dots);
    handle(&bed.0, ClientMsg::ClearBenchMarks).await;
    assert!(bed.marks().is_empty());
    tokio::time::sleep(Duration::from_millis(500)).await;

    // The pointer shows where it will go, and cannot mark.
    bed.send(ClientMsg::Frame {
        polygon: vec![
            Point::new(-9.0, -4.0),
            Point::new(9.0, -4.0),
            Point::new(9.0, 4.0),
        ],
        polygons: Vec::new(),
    });
    tokio::time::sleep(Duration::from_millis(600)).await;
    // The picture draws the pointer along this trail.
    let trail = bed.0.bench.as_ref().unwrap().board.lock().trail.clone();
    assert!(trail.len() > 1 && trail.iter().any(|p| *p != trail[0]));
    assert!(lock(&bed.0.engine).live(Instant::now()).framing);

    // So does a saved project in its place.
    let project = "/api/studio/projects/plate";
    let load = format!("{project}/load");
    assert_eq!(bed.post(project, "").await.0, StatusCode::OK);
    bed.send(arm.clone());
    bed.until("ready", |p| *p == Phase::Ready).await;
    assert_eq!(bed.post(&load, "").await.0, StatusCode::OK);
    assert!(!lock(&bed.0.engine).live(Instant::now()).armed);
    bed.compiled().await;

    // An edit takes the arming away.
    bed.send(arm.clone());
    bed.until("ready", |p| *p == Phase::Ready).await;
    let doc = Box::new(Document::clone(&lock(&bed.0.engine).doc()));
    bed.send(ClientMsg::UpdateDocument { doc });
    bed.click().await;
    assert!(!lock(&bed.0.engine).busy());
    let compiled = bed.compiled().await;

    // A hand holds it back.
    bed.send(arm);
    bed.until("ready", |p| *p == Phase::Ready).await;
    bed.set(|b| b.hand = true);
    bed.until("the hand to be noticed", |p| {
        matches!(p, Phase::Settle { .. })
    })
    .await;
    bed.set(|b| b.hand = false);
    bed.until("ready", |p| *p == Phase::Ready).await;
    assert_eq!(all_marks().len(), dots);
    bed.click().await;
    bed.until("marking", |p| matches!(p, Phase::Marking { .. }))
        .await;
    // Nothing takes the document away under the laser.
    assert_eq!(bed.post(&load, "").await.0, StatusCode::CONFLICT);
    bed.until("the end", |p| {
        !matches!(p, Phase::Checking | Phase::Marking { .. })
    })
    .await;
    assert_eq!(bed.phase(), Phase::Disarmed, "{:?}", bed.said());
    bed.settled(dir.path()).await;

    // It is in the history shortly after.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (_, body) = bed.get("/api/studio/history").await;
    let runs: Vec<RunRecord> = serde_json::from_slice(&body).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].outcome, "completed");
    assert_eq!(runs[0].doc_version, compiled.version);
    assert!(runs[0].elapsed_seconds > 0.0 && runs[0].strokes > 0);

    // Everything once, and on the bed where the document has it.
    let marks = all_marks()[dots..].to_vec();
    assert_eq!(marks.len(), compiled.lines.len());
    let bounds =
        shared::Bounds::of(marks.iter().flat_map(|m| [m.from, m.to]).map(galvo_to_bed)).unwrap();
    let wanted = added
        .added_ids
        .iter()
        .filter_map(|&id| added.doc.world_bounds(id))
        .fold(bounds, |all, b| {
            shared::Bounds::of([all.min, all.max, b.min, b.max]).unwrap()
        });
    assert!(
        bounds.min.distance(wanted.min) < 0.3,
        "{bounds:?} {wanted:?}"
    );
    assert!(
        bounds.max.distance(wanted.max) < 0.3,
        "{bounds:?} {wanted:?}"
    );
    assert!(bounds.width() > 16.0 && bounds.height() > 5.5);
    // The scrap keeps them while the shots are on the bench.
    bed.show(WorkspaceMode::Shots).await;
    assert!(bed.marks().is_empty());
    bed.show(WorkspaceMode::Studio).await;
    assert_eq!(bed.marks().len(), marks.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn studio_files_survive_and_stay_in_their_place() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    // The smallest PNG there is, one pixel.
    let png: Vec<u8> = [
        &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0\x3a\x7e\x9b\x55"[..],
        &b"\0\0\0\nIDAT\x78\x9c\x63\0\0\0\x02\0\x01\x48\xaf\xa4\x71\0\0\0\0IEND\xaeB`\x82"[..],
    ]
    .concat();
    let (status, body) = bed
        .post("/api/studio/import-image?name=dot.png", png.clone())
        .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let added: ImportResponse = serde_json::from_slice(&body).unwrap();
    let object = added.doc.get(added.added_ids[0]).unwrap();
    let ObjectKind::Raster {
        asset_id, width_mm, ..
    } = &object.kind
    else {
        panic!("not a picture");
    };
    assert_eq!((object.name.as_str(), *width_mm), ("dot.png", 40.0));
    let bounds = added.doc.world_bounds(object.id).unwrap();
    assert!(bounds.centre().distance(Point::default()) < 1e-9);

    let path = format!("/api/studio/assets/{asset_id}");
    let app = build_app(bed.0.clone());
    let request = Request::get(&path).body(Body::empty()).unwrap();
    let answer = app.oneshot(request).await.unwrap();
    assert_eq!(answer.headers()["content-type"], "image/png");
    assert_eq!(bed.get(&path).await.1, png);
    for bad in ["nothing", "..%2Fworkspace.json", "..%2Fcamera.json"] {
        let (status, _) = bed.get(&format!("/api/studio/assets/{bad}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{bad}");
    }
    let before = lock(&bed.0.engine).doc();
    for (route, junk) in [
        ("import-image", &b"GIF89a\x01\0\x01\0\0\0\0"[..]),
        ("import-image", &png[..20]),
        ("import-svg", b"junk"),
    ] {
        let (status, _) = bed
            .post(&format!("/api/studio/{route}"), junk.to_vec())
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{route}");
    }
    let (status, _) = bed
        .post("/api/studio/import-image", vec![0; (16 << 20) + 1])
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(Arc::ptr_eq(&before, &lock(&bed.0.engine).doc()));

    // Within a moment it is on disk, and comes back after a restart.
    bed.show(WorkspaceMode::Shots).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    let mut engine = crate::engine::Engine::new(dir.path().into(), true, Instant::now());
    engine.restore();
    assert_eq!(engine.doc(), before);
    assert_eq!(engine.workspace(), WorkspaceMode::Shots);
}

#[tokio::test(flavor = "multi_thread")]
async fn projects_grids_and_exports_over_http() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    let objects = || lock(&bed.0.engine).doc().objects.len();
    let read = |body: &[u8]| -> Vec<ProjectSummary> { serde_json::from_slice(body).unwrap() };

    let (status, body) = bed.get("/api/studio/projects").await;
    assert_eq!((status, read(&body).len()), (StatusCode::OK, 0));
    let (_, body) = bed.get("/api/studio/history").await;
    assert_eq!(body, b"[]");

    // Squares to try a material with. They replace nothing, and compile to something.
    let grid = |request: &TestGridRequest| {
        Request::post("/api/studio/test-grid")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(request).unwrap()))
            .unwrap()
    };
    let (status, body) = bed.request(grid(&TestGridRequest::default())).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let added: ImportResponse = serde_json::from_slice(&body).unwrap();
    assert!(added.added_ids.len() >= 20 && objects() == added.doc.objects.len());
    assert_eq!(bed.compiled().await.refusal(), None);
    let before = objects();
    let useless = TestGridRequest {
        cols: 0,
        ..Default::default()
    };
    let (status, _) = bed.request(grid(&useless)).await;
    assert_eq!(
        (status, objects()),
        (StatusCode::UNPROCESSABLE_ENTITY, before)
    );

    // Saved, emptied, and back again.
    let (status, body) = bed.post("/api/studio/projects/My%20grid", "").await;
    assert_eq!(status, StatusCode::OK);
    let saved: ProjectSummary = serde_json::from_slice(&body).unwrap();
    assert_eq!((saved.name.as_str(), saved.objects), ("My grid", before));
    let mut doc = Document::clone(&lock(&bed.0.engine).doc());
    doc.objects.clear();
    doc.name = "Evil\"\r\nX: y é".into();
    let doc = Box::new(doc);
    bed.send(ClientMsg::UpdateDocument { doc });
    let version = lock(&bed.0.engine).doc().version;

    let app = build_app(bed.0.clone());
    let request = Request::get("/api/studio/export-svg")
        .body(Body::empty())
        .unwrap();
    let answer = app.oneshot(request).await.unwrap();
    assert_eq!(answer.headers()["content-type"], "image/svg+xml");
    assert_eq!(
        answer.headers()["content-disposition"],
        "attachment; filename=\"Evil___X_ y _.svg\""
    );
    let (_, svg) = bed.get("/api/studio/export-svg").await;
    assert!(String::from_utf8(svg).unwrap().contains("<svg"));

    let (status, body) = bed.post("/api/studio/projects/My%20grid/load", "").await;
    assert_eq!(status, StatusCode::OK);
    let loaded: Document = serde_json::from_slice(&body).unwrap();
    assert_eq!((loaded.objects.len(), objects()), (before, before));
    assert_eq!(loaded.version, version + 1);

    let remove = |name: &str| {
        Request::delete(format!("/api/studio/projects/{name}"))
            .body(Body::empty())
            .unwrap()
    };
    let (_, body) = bed.get("/api/studio/projects").await;
    assert_eq!(read(&body), [saved]);
    let (status, _) = bed.request(remove("My%20grid")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = bed.request(remove("My%20grid")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = bed.post("/api/studio/projects/My%20grid/load", "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for bad in ["..%2Fworkspace", "..%2Fcamera", ".hidden"] {
        let (status, _) = bed.post(&format!("/api/studio/projects/{bad}"), "").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        let (status, _) = bed.request(remove(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn phone_photos_lie_upright() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    // 3 × 2 pixels as stored, to be turned a quarter clockwise.
    let (status, body) = bed
        .post("/api/studio/import-image?name=phone", photo(6, true))
        .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let added: ImportResponse = serde_json::from_slice(&body).unwrap();
    let object = added.doc.get(added.added_ids[0]).unwrap();
    let bounds = added.doc.world_bounds(object.id).unwrap();
    assert!((bounds.height() - 40.0).abs() < 1e-9 && (bounds.width() - 80.0 / 3.0).abs() < 1e-9);
    assert!(bounds.centre().distance(Point::default()) < 1e-9);
    // Its first pixel is at the upper right.
    let first = added.doc.world_affine(object.id).apply(Point::default());
    assert!(first.x > 0.0 && first.y < 0.0);
    let ObjectKind::Raster { asset_id, .. } = &object.kind else {
        panic!("not a picture");
    };
    // What the browser gets no longer asks to be turned.
    let (_, kept) = bed.get(&format!("/api/studio/assets/{asset_id}")).await;
    assert_eq!(kept, photo(1, true));
}

/// A document near the limit of what one run may hold, while the engine has to keep answering
/// like it does for the laser and the camera.
#[tokio::test(flavor = "multi_thread")]
async fn heavy_artwork_does_not_hold_up_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="60mm" viewBox="0 0 60 60">"#,
    );
    for i in 0..60 {
        for j in 0..60 {
            svg += &format!(r#"<circle cx="{i}.5" cy="{j}.5" r="0.4"/>"#);
        }
    }
    svg += "</svg>";
    let (status, _) = bed.post("/api/studio/import-svg", svg).await;
    assert_eq!(status, StatusCode::OK);
    let mut doc = Document::clone(&lock(&bed.0.engine).doc());
    for rule in &mut doc.color_rules {
        if let OpKind::Fill(fill) = &mut rule.op.kind {
            fill.pitch_mm = 0.02;
        }
    }
    let doc = Box::new(doc);
    let started = Instant::now();
    bed.send(ClientMsg::UpdateDocument { doc });
    let version = lock(&bed.0.engine).doc().version;
    let mut worst = Duration::ZERO;
    let mut looks = 0;
    let compiled = loop {
        let asked = Instant::now();
        let latest = {
            let mut e = lock(&bed.0.engine);
            let _ = e.live(Instant::now());
            let _ = e.task(Instant::now());
            e.latest_compiled()
        };
        worst = worst.max(asked.elapsed());
        looks += 1;
        if let Some(done) = latest.filter(|c| c.version == version) {
            break done;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "no toolpath");
        std::thread::sleep(Duration::from_millis(2));
    };
    println!(
        "{} lines, {} lists in {:?}; {looks} looks, the slowest {worst:?}",
        compiled.lines.len(),
        compiled.lists.len(),
        started.elapsed(),
    );
    assert_eq!(compiled.refusal(), None);
    assert!(compiled.lines.len() > 100_000);
    // New lists are held back after 400 ms without a good frame.
    assert!(worst < Duration::from_millis(200), "{worst:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn red_pointer_calibration_succeeds_without_firing_uv() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    // Wait until laser is connected and camera has produced a fresh frame.
    let wait = Instant::now() + Duration::from_secs(10);
    loop {
        let live = lock(&bed.0.engine).live(Instant::now());
        if live.machine.connected && live.frames_per_second > 0.0 {
            break;
        }
        assert!(Instant::now() < wait, "simulator never came online");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Even with the door open, red-pointer calibration runs and never fires UV.
    bed.set(|b| b.door_open = true);
    tokio::time::sleep(Duration::from_millis(250)).await;
    bed.send(ClientMsg::CalibratePointer);

    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let live = lock(&bed.0.engine).live(Instant::now());
        if live.calibration == Calibration::Done {
            assert!(
                live.camera_map.inliers >= 20,
                "expected >=20 inliers, got {}",
                live.camera_map.inliers
            );
            assert!(
                live.camera_map.rms_px < 1.0,
                "expected <1.0 px RMS, got {:.3}",
                live.camera_map.rms_px
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "red-pointer calibration did not finish: {:?}",
            live.phase
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Zero UV marks should have been fired onto the simulated workbench!
    assert!(
        bed.marks().is_empty(),
        "UV laser must never fire during red-pointer calibration"
    );
    // And camera.json must be persisted to disk.
    assert!(dir.path().join("camera.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn studio_cut_z_stepping_steps_down_and_returns_to_surface() {
    let dir = tempfile::tempdir().unwrap();
    let bed = Bed(start(&config(dir.path()), true).unwrap());
    let wait = Instant::now() + Duration::from_secs(10);
    loop {
        let live = lock(&bed.0.engine).live(Instant::now());
        if live.machine.connected && live.frames_per_second > 0.0 {
            break;
        }
        assert!(Instant::now() < wait, "simulator never came online");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    bed.show(WorkspaceMode::Studio).await;
    let mut doc = Document::new("z-step-cut");
    let id = doc.alloc_id();
    let mut cut_op = shared::LaserOp::default_cut();
    cut_op.pen.passes = 1;
    cut_op.kind = shared::OpKind::Cut(shared::CutParams {
        kerf_offset_mm: 0.0,
        tab_count: 0,
        cooldown_ms: 0,
        z_step_mm: 0.25,
        z_steps: 3,
        ..Default::default()
    });
    doc.objects.push(shared::SceneObject {
        id,
        name: "Square Cut".into(),
        parent: None,
        visible: true,
        locked: false,
        order: 0,
        transform: shared::Transform2D::translate(-5.0, -5.0),
        kind: shared::ObjectKind::Primitive(shared::PrimitiveShape::Rect {
            width: 10.0,
            height: 10.0,
            corner_radius: 0.0,
        }),
        op: shared::OpBinding::Custom(cut_op),
        swatch_color: None,
    });
    bed.send(ClientMsg::UpdateDocument { doc: Box::new(doc) });
    let compiled = bed.compiled().await;
    assert_eq!(
        compiled.refusal(),
        None,
        "{:?}",
        compiled.preview.diagnostics
    );
    assert_eq!(compiled.steps.len(), 6);

    let initial_axis = bed.0.bench.as_ref().unwrap().board.lock().axis;
    bed.send(ClientMsg::ArmStudio {
        ignore_door: false,
        ignore_calibration: true,
    });
    bed.until("ready", |p| *p == Phase::Ready).await;
    bed.click().await;
    bed.until("marking", |p| matches!(p, Phase::Marking { .. }))
        .await;
    bed.until("completed", |p| {
        !matches!(p, Phase::Checking | Phase::Marking { .. })
    })
    .await;

    assert_eq!(bed.phase(), Phase::Disarmed, "{:?}", bed.said());
    let (final_axis, z_moves, marks) = {
        let board = bed.0.bench.as_ref().unwrap().board.lock();
        (board.axis, board.z_moves.clone(), board.marks.clone())
    };
    assert_eq!(z_moves, vec![-200, -200, 400]);
    assert_eq!(final_axis, initial_axis);
    // 3 layers of a 10x10 mm square (40 mm perimeter each = 120 mm total cut length).
    assert_eq!(marks.len() % 3, 0);
    assert!(marks.len() >= compiled.lines.len() * 3);
    let total_mm: f64 = marks.iter().map(|s| s.from.distance(s.to)).sum();
    assert!(
        (total_mm - 120.0).abs() < 0.2,
        "expected ~120.0 mm across 3 cut layers, got {total_mm:.3} mm"
    );
    bed.settled(dir.path()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn scriptable_star_marking_api_and_preview_port() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.preview_port = Some(3001);
    let bed = Bed(start(&cfg, true).unwrap());
    let wait = Instant::now() + Duration::from_secs(10);
    loop {
        let live = lock(&bed.0.engine).live(Instant::now());
        if live.machine.connected && live.frames_per_second > 0.0 && bed.0.frames.borrow().is_some()
        {
            break;
        }
        assert!(Instant::now() < wait, "simulator never came online");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 1. Fetch live context (with inline base64 frame) and standalone JPEG frame.
    let (code, body) = bed
        .get("/api/script/context?include_frame=true&include_preview=true")
        .await;
    assert_eq!(code, StatusCode::OK);
    let ctx: shared::ScriptContext = serde_json::from_slice(&body).unwrap();
    assert!(ctx.frame.available);
    assert!(ctx
        .frame
        .jpeg_base64
        .as_deref()
        .is_some_and(|s| s.len() > 100));
    assert_eq!(ctx.preview_port, Some(3001));

    let (code, jpeg) = bed.get(shared::SCRIPT_FRAME_PATH).await;
    assert_eq!(code, StatusCode::OK);
    assert!(jpeg.starts_with(&[0xff, 0xd8]), "expected JPEG SOI header");

    // 2. Stage a parametric starfield with keepouts, explicit alignment, and preset.
    let mark_req = shared::ScriptMarkRequest {
        name: Some("Constellation Plate".into()),
        replace: true,
        alignment: Some(shared::ScriptAlignment {
            tx_mm: 2.5,
            ty_mm: -1.5,
            rotation_deg: 15.0,
            label: Some("Fixture A".into()),
            ..Default::default()
        }),
        stars: Some(shared::StarfieldSpec {
            width_mm: 40.0,
            height_mm: 30.0,
            seed: 99,
            star_count: 18,
            dot_count: 24,
            keepouts: vec![shared::KeepoutZone::Rect {
                x: -6.0,
                y: -4.0,
                width: 12.0,
                height: 8.0,
            }],
            ..Default::default()
        }),
        preset: Some("cf-white".into()),
        arm: true,
        ignore_calibration: true,
        ..Default::default()
    };
    let req = Request::post(shared::SCRIPT_MARK_PATH)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&mark_req).unwrap()))
        .unwrap();
    let (code, body) = bed.request(req).await;
    assert_eq!(
        code,
        StatusCode::OK,
        "mark failed: {}",
        String::from_utf8_lossy(&body)
    );
    let staged: shared::ScriptMarkResponse = serde_json::from_slice(&body).unwrap();
    assert!(staged.stars_placed >= 20, "placed {}", staged.stars_placed);
    assert!(staged.alignment_applied.is_some());
    assert!(staged.arm_error.is_none(), "{:?}", staged.arm_error);
    assert!(staged.next_pedal.armed);
    assert!(staged.next_pedal.strokes > 0);
    assert_eq!(staged.next_pedal.doc_name, "Constellation Plate");
    assert_eq!(staged.next_pedal.compiled_version, Some(staged.doc_version));
    // Wait for vision to deliver a fresh post-arm clear-view frame so Phase::Ready is reached.
    bed.until("armed starfield ready", |p| *p == Phase::Ready)
        .await;

    // 3. Dedicated preview-port router serves HTML, SVG, JPEG frame, and full state.json.
    let preview_get = |path: &'static str| {
        let state = bed.0.clone();
        async move {
            let resp = build_preview_app(state)
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 24)
                .await
                .unwrap()
                .to_vec();
            (status, bytes)
        }
    };

    let (code, html_bytes) = preview_get("/").await;
    assert_eq!(code, StatusCode::OK);
    let html = String::from_utf8(html_bytes).unwrap();
    assert!(html.contains("NEXT PEDAL PUSH"));
    assert!(html.contains("PREVIEW PORT :3001"));

    let (code, svg_bytes) = preview_get("/preview.svg").await;
    assert_eq!(code, StatusCode::OK);
    let svg = String::from_utf8(svg_bytes).unwrap();
    assert!(svg.starts_with("<svg "));
    assert!(svg.contains("Constellation Plate"));
    assert!(svg.contains("<path d=\"M"));

    let (code, pframe) = preview_get("/frame.jpg").await;
    assert_eq!(code, StatusCode::OK);
    assert!(pframe.starts_with(&[0xff, 0xd8]));

    let (code, state_bytes) = preview_get("/state.json").await;
    assert_eq!(code, StatusCode::OK);
    let pstate: shared::ScriptContext = serde_json::from_slice(&state_bytes).unwrap();
    assert!(pstate.preview.is_some());
    assert!(pstate.next_pedal.will_fire_on_pedal);
    assert_eq!(
        pstate.alignment.as_ref().and_then(|a| a.label.as_deref()),
        Some("Fixture A")
    );
    assert!(pstate.preview.as_ref().unwrap().total_strokes > 0);

    // 4. Disarm, stage custom SVG with alignment, re-arm via /api/script/arm, and fire via pedal!
    let (code, body) = bed.post(shared::SCRIPT_DISARM_PATH, Body::empty()).await;
    assert_eq!(code, StatusCode::OK);
    let disarmed: shared::NextPedalSummary = serde_json::from_slice(&body).unwrap();
    assert!(!disarmed.armed);

    let svg_req = shared::ScriptMarkRequest {
        name: Some("Script Ring".into()),
        replace: true,
        alignment: Some(shared::ScriptAlignment {
            tx_mm: -4.0,
            ty_mm: 3.0,
            ..Default::default()
        }),
        svg: Some(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="12mm" height="12mm" viewBox="0 0 12 12"><circle cx="6" cy="6" r="4" fill="none" stroke="#000" stroke-width="0.2"/></svg>"##
                .into(),
        ),
        preset: Some("al-score".into()),
        arm: false,
        ..Default::default()
    };
    let req = Request::post(shared::SCRIPT_STAGE_PATH)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&svg_req).unwrap()))
        .unwrap();
    let (code, body) = bed.request(req).await;
    assert_eq!(
        code,
        StatusCode::OK,
        "stage failed: {}",
        String::from_utf8_lossy(&body)
    );
    let svg_staged: shared::ScriptMarkResponse = serde_json::from_slice(&body).unwrap();
    assert!(svg_staged.next_pedal.polylines > 0);
    assert!(!svg_staged.next_pedal.armed);

    let arm_req = Request::post(shared::SCRIPT_ARM_PATH)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&shared::ScriptArmRequest {
                ignore_door: false,
                ignore_calibration: true,
            })
            .unwrap(),
        ))
        .unwrap();
    let (code, body) = bed.request(arm_req).await;
    assert_eq!(
        code,
        StatusCode::OK,
        "arm failed: {}",
        String::from_utf8_lossy(&body)
    );
    bed.until("ready", |p| *p == Phase::Ready).await;
    bed.click().await;
    bed.until("marking", |p| matches!(p, Phase::Marking { .. }))
        .await;
    bed.until("completed", |p| {
        !matches!(p, Phase::Checking | Phase::Marking { .. })
    })
    .await;
    assert_eq!(bed.phase(), Phase::Disarmed, "{:?}", bed.said());
    bed.settled(dir.path()).await;
    let mark_count = bed.0.bench.as_ref().unwrap().board.lock().marks.len();
    assert!(
        mark_count > 0,
        "expected pedal push to mark script-staged SVG"
    );
}
