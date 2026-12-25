//! The one thread that talks to the laser.

use crate::camera::Frame;
use crate::engine::{Engine, Firing, Task};
use crate::lock;
use crate::studio::StudioStep;
use laser::link::{Link, Status, Transport};
use laser::records::{framing_polygons, marking, moving, List, Z_PULSES_PER_MM};
use laser::run::{move_z, preflight, run, stop, Mode, Next, Pedal};
use laser::store::Store;
use laser::{profile, Fault};
use shared::{Level, Point};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

const POINTER_MISSES: u32 = 10;
const POINTER_OFF_SETTLE: Duration = Duration::from_millis(240);
const POINTER_ON_SETTLE: Duration = Duration::from_millis(200);
const POINTER_BG_TIMEOUT: Duration = Duration::from_millis(1200);
const POINTER_POINT_TIMEOUT: Duration = Duration::from_millis(850);

pub type Opener = Box<dyn FnMut() -> Result<Box<dyn Transport>, Fault> + Send>;

pub struct Laser {
    pub engine: Arc<Mutex<Engine>>,
    pub open: Opener,
    /// Compare the settings stored in the machine with what the driver assumes.
    pub check_profile: bool,
    pub state: PathBuf,
    pub frames: watch::Receiver<Option<Arc<Frame>>>,
}

struct Session {
    link: Link,
    store: Store,
    pedal: Pedal,
    /// How far along its outline the pointer is.
    walked: f64,
    misses: u32,
}

/// Whether the connection is still usable.
fn lost(e: &Fault) -> bool {
    matches!(e, Fault::Usb(_) | Fault::Timeout | Fault::Store(_))
}

fn decode_rgb(jpeg: &[u8]) -> Option<(Vec<u8>, usize, usize)> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let pixels = decoder.decode().ok()?;
    let (w, h) = decoder.dimensions()?;
    Some((pixels, w, h))
}

/// Serpentine 5×5 grid spanning 60×60 mm inside the 69×69 mm galvo field.
fn pointer_grid() -> Vec<Point> {
    const COORDS: [f64; 5] = [-30.0, -15.0, 0.0, 15.0, 30.0];
    let mut out = Vec::with_capacity(25);
    for (row, &y) in COORDS.iter().enumerate() {
        if row % 2 == 0 {
            for &x in &COORDS {
                out.push(Point::new(x, y));
            }
        } else {
            for &x in COORDS.iter().rev() {
                out.push(Point::new(x, y));
            }
        }
    }
    out
}

/// Passes a status on, and the pedal event it completes. True when a shot is wanted.
fn watch_inputs(engine: &Mutex<Engine>, pedal: &mut Pedal, s: &Status) -> bool {
    let event = pedal.update(s.inputs);
    let mut e = lock(engine);
    e.inputs(s, Instant::now());
    if let Some(event) = event {
        e.pedal(event, Instant::now());
    }
    e.busy()
}

/// Decides about every status while marking. Of the lists, `taken` are out of the queue. The
/// newest is sent as soon as this says go, and only then counts as `sent`.
#[cfg(test)]
pub fn supervise(
    e: &mut Engine,
    status: &Status,
    lists: &[List],
    taken: usize,
    sent: &mut usize,
    now: Instant,
) -> Result<Next, Fault> {
    supervise_step(e, status, lists, taken, sent, 0, lists.len().max(1), now)
}

#[allow(clippy::too_many_arguments)]
fn supervise_step(
    e: &mut Engine,
    status: &Status,
    lists: &[List],
    taken: usize,
    sent: &mut usize,
    done_units: usize,
    total_units: usize,
    now: Instant,
) -> Result<Next, Fault> {
    e.inputs(status, now);
    if let Some(by) = e.stop_request(now) {
        return Err(Fault::Stopped(by));
    }
    if e.on_hold(now) {
        return Ok(Next::Hold);
    }
    if taken > *sent {
        *sent = taken;
        let i = taken - 1;
        let part = (done_units + i) as f32 / total_units.max(1) as f32;
        e.progress(!lists[i].is_dark(), part, lists[i].finished + 1);
    }
    Ok(Next::Go)
}

impl Laser {
    pub fn run(mut self) {
        loop {
            match self.connect() {
                Ok(mut session) => {
                    {
                        let mut e = lock(&self.engine);
                        e.machine.connected = true;
                        e.machine.problem = None;
                    }
                    let error = loop {
                        if let Err(e) = self.step(&mut session) {
                            break e;
                        }
                    };
                    tracing::warn!("laser connection lost: {error}");
                    self.report(&error);
                }
                Err(error) => self.report(&error),
            }
            sleep(Duration::from_secs(2));
        }
    }

    fn report(&self, error: &Fault) {
        lock(&self.engine).disconnected(error.to_string());
    }

    fn connect(&mut self) -> Result<Session, Fault> {
        let store = Store::open(&self.state)?;
        let mut link = Link::new((self.open)()?)?;
        stop(&mut link)?;
        if self.check_profile {
            profile::check(&mut link)?;
        }
        if let Some(what) = store.pending() {
            lock(&self.engine).fail(format!("The last run ({what}) did not end cleanly."));
        }
        Ok(Session {
            link,
            store,
            pedal: Pedal::default(),
            walked: 0.0,
            misses: 0,
        })
    }

    fn step(&self, s: &mut Session) -> Result<(), Fault> {
        let task = lock(&self.engine).task(Instant::now());
        match task {
            Task::Rest => {
                watch_inputs(&self.engine, &mut s.pedal, &s.link.status()?);
                sleep(Duration::from_millis(40));
            }
            Task::Point(outline) => self.point(s, outline)?,
            Task::CalibratePointer => self.calibrate_pointer(s)?,
            Task::Check => {
                watch_inputs(&self.engine, &mut s.pedal, &s.link.status()?);
                let ready = lock(&self.engine).prepare(Instant::now());
                match ready {
                    Some(Ok(firing)) => self.fire(s, &firing)?,
                    Some(Err(reason)) => lock(&self.engine).not_started(&reason),
                    None => sleep(Duration::from_millis(40)),
                }
            }
            Task::Settle(fault) => {
                let checked = preflight(&mut s.link, Mode::Mark { ignore_door: true });
                match checked {
                    Ok(_) if !lock(&self.engine).accounted_for() => {}
                    Ok(_) => {
                        let pending = s.store.pending();
                        s.store.log("inspected", &pending)?;
                        if pending.is_some() {
                            s.store.settle()?;
                        }
                        lock(&self.engine).settled(fault);
                    }
                    Err(e) => {
                        lock(&self.engine).notify(Level::Danger, format!("Not cleared: {e}"));
                        if lost(&e) {
                            return Err(e);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Traces the outline(s) until the pedal clicks or there is something else to do.
    fn point(&self, s: &mut Session, mut outlines: Vec<Vec<Point>>) -> Result<(), Fault> {
        let started = Instant::now();
        let engine = &self.engine;
        let walked = &mut s.walked;
        let lists = std::iter::from_fn(|| {
            match lock(engine).task(Instant::now()) {
                Task::Point(now) => outlines = now,
                _ => return None,
            }
            Some(framing_polygons(&outlines, walked))
        });
        let pedal = &mut s.pedal;
        let result = run(&mut s.link, lists, Mode::Pointer, &mut s.store, |status| {
            Ok(if watch_inputs(engine, pedal, status) {
                Next::End
            } else {
                Next::Go
            })
        });
        match result {
            Ok(_) => s.misses = 0,
            Err(e) if lost(&e) => return Err(e),
            Err(e) => {
                // The laser is not involved, so a hiccup is only worth another try.
                tracing::warn!("pointer paused: {e}");
                s.pedal = Pedal::default();
                lock(engine).pointer_paused();
                s.misses = if started.elapsed() < Duration::from_secs(2) {
                    s.misses + 1
                } else {
                    1
                };
                if s.misses >= POINTER_MISSES {
                    s.misses = 0;
                    lock(engine).fail(format!("The pointer keeps stopping: {e}"));
                }
                sleep(Duration::from_millis(300));
            }
        }
        Ok(())
    }

    fn latest_frame_after(&self, after: Instant) -> Option<Arc<Frame>> {
        self.frames
            .borrow()
            .as_ref()
            .filter(|f| f.at >= after)
            .cloned()
    }

    /// Steps the eye-safe red pilot diode across 25 galvo coordinates (`Mode::Pointer`, UV gate
    /// never opens), diffs each lit RGB frame against a pointer-off background frame, and passes
    /// the matched `(galvo_mm, picture_px)` pairs back to [`Engine::pointer_calibrated`].
    fn calibrate_pointer(&self, s: &mut Session) -> Result<(), Fault> {
        let engine = &self.engine;
        let still_calibrating =
            || matches!(lock(engine).task(Instant::now()), Task::CalibratePointer);

        // Step 0: explicitly turn red pointer OFF and park mirrors at centre.
        let mut last_axis = None;
        let off_result = run(
            &mut s.link,
            std::iter::once(moving(&[(Point::default(), 20_000)], false)),
            Mode::Pointer,
            &mut s.store,
            |status| {
                last_axis = Some(status.axis);
                watch_inputs(engine, &mut s.pedal, status);
                Ok(if still_calibrating() {
                    Next::Go
                } else {
                    Next::End
                })
            },
        );
        match off_result {
            Ok(_) => {}
            Err(e) if lost(&e) => return Err(e),
            Err(e) => {
                tracing::warn!("red-pointer calibration failed turning pointer off: {e}");
                lock(engine).pointer_calibrated(Vec::new(), last_axis, Instant::now());
                return Ok(());
            }
        }
        if !still_calibrating() {
            return Ok(());
        }

        // Wait for a fresh pointer-off background frame after pipeline latency has flushed.
        let off_at = Instant::now();
        let bg_min = off_at + POINTER_OFF_SETTLE;
        let bg_frame = loop {
            if !still_calibrating() {
                return Ok(());
            }
            if let Some(frame) = self.latest_frame_after(bg_min) {
                break Some(frame);
            }
            if off_at.elapsed() >= POINTER_BG_TIMEOUT {
                break None;
            }
            sleep(Duration::from_millis(25));
        };
        let Some((bg_rgb, bg_w, bg_h)) = bg_frame.and_then(|f| decode_rgb(&f.jpeg)) else {
            tracing::warn!("red-pointer calibration: no fresh background frame");
            lock(engine).pointer_calibrated(Vec::new(), last_axis, Instant::now());
            return Ok(());
        };

        // Step 1: sweep the 5×5 serpentine grid strictly under Mode::Pointer (UV laser OFF).
        struct CalState {
            idx: usize,
            jumped: bool,
            lit_since: Option<Instant>,
            last_checked_at: Option<Instant>,
            pairs: Vec<(Point, Point)>,
            last_axis: Option<i64>,
            cancelled: bool,
        }

        let points = pointer_grid();
        let total = points.len();
        let state = RefCell::new(CalState {
            idx: 0,
            jumped: false,
            lit_since: None,
            last_checked_at: None,
            pairs: Vec::with_capacity(total),
            last_axis,
            cancelled: false,
        });

        let lists = std::iter::from_fn(|| loop {
            let mut st = state.borrow_mut();
            if st.cancelled || st.idx >= total {
                return None;
            }
            if !still_calibrating() {
                st.cancelled = true;
                return None;
            }
            let pt = points[st.idx];
            if !st.jumped {
                // Dark move to target coordinate so rolling shutter never sees a streak.
                st.jumped = true;
                st.lit_since = None;
                st.last_checked_at = None;
                return Some(moving(&[(pt, 20_000)], false));
            }
            match st.lit_since {
                None => {
                    // Turn red pointer ON and hold steady for 220 ms (under MAX_LIST_US = 250 ms).
                    st.lit_since = Some(Instant::now());
                    return Some(moving(
                        &[
                            (pt, 20_000),
                            (pt, 50_000),
                            (pt, 50_000),
                            (pt, 50_000),
                            (pt, 50_000),
                        ],
                        true,
                    ));
                }
                Some(since) => {
                    let min_at = since + POINTER_ON_SETTLE;
                    let fresh = self
                        .latest_frame_after(min_at)
                        .filter(|f| st.last_checked_at.is_none_or(|prev| f.at > prev));
                    let mut advance = false;
                    if let Some(frame) = fresh {
                        st.last_checked_at = Some(frame.at);
                        if let Some((rgb, w, h)) = decode_rgb(&frame.jpeg) {
                            if w == bg_w && h == bg_h {
                                if let Some(dot) = vision::find_red_dot(&bg_rgb, &rgb, w, h) {
                                    tracing::debug!(
                                        idx = st.idx,
                                        galvo_x = pt.x,
                                        galvo_y = pt.y,
                                        px_x = dot.x,
                                        px_y = dot.y,
                                        "red pointer dot located"
                                    );
                                    st.pairs.push((pt, dot));
                                    advance = true;
                                }
                            }
                        }
                    }
                    if advance || since.elapsed() >= POINTER_POINT_TIMEOUT {
                        st.idx += 1;
                        st.jumped = false;
                        st.lit_since = None;
                        let done = st.idx as f32 / total as f32;
                        let found = st.pairs.len();
                        lock(engine).pointer_cal_progress(done, found, total);
                        continue;
                    }
                    // Hold steady another 100 ms to capture one more clean frame.
                    return Some(moving(&[(pt, 50_000), (pt, 50_000)], true));
                }
            }
        });

        let pedal = &mut s.pedal;
        let result = run(&mut s.link, lists, Mode::Pointer, &mut s.store, |status| {
            watch_inputs(engine, pedal, status);
            let mut st = state.borrow_mut();
            st.last_axis = Some(status.axis);
            if !still_calibrating() {
                st.cancelled = true;
                return Ok(Next::End);
            }
            Ok(Next::Go)
        });
        let st = state.into_inner();
        match result {
            Ok(_) => {
                if !st.cancelled {
                    tracing::info!(
                        "red-pointer calibration finished: {}/{} dots found",
                        st.pairs.len(),
                        total
                    );
                    lock(engine).pointer_calibrated(st.pairs, st.last_axis, Instant::now());
                }
                Ok(())
            }
            Err(e) if lost(&e) => Err(e),
            Err(e) => {
                tracing::warn!("red-pointer calibration interrupted: {e}");
                if !st.cancelled {
                    lock(engine).pointer_calibrated(st.pairs, st.last_axis, Instant::now());
                }
                Ok(())
            }
        }
    }

    fn fire(&self, s: &mut Session, firing: &Firing) -> Result<(), Fault> {
        let mode = Mode::Mark {
            ignore_door: firing.ignore_door,
        };
        // The pointer may have left the mirrors anywhere.
        let ready = moving(&[(Point::default(), 40_000)], false).and_then(|centre| {
            let mut steps = match &firing.studio {
                Some(compiled) => compiled.steps.clone(),
                None => vec![StudioStep::Mark(marking(&firing.groups)?)],
            };
            if let Some(StudioStep::Mark(first)) = steps.first_mut() {
                first.insert(0, centre);
            } else {
                steps.insert(0, StudioStep::Mark(vec![centre]));
            }
            let surface_axis = preflight(&mut s.link, mode)?.axis;
            Ok((steps, surface_axis))
        });
        let (steps, surface_axis) = match ready {
            Ok(pair) => pair,
            Err(e) => {
                lock(&self.engine).not_started(&e.to_string());
                return if lost(&e) { Err(e) } else { Ok(()) };
            }
        };
        if let Err(e) = s.store.begin(&firing.name) {
            let mut engine = lock(&self.engine);
            engine.not_started("The run could not be recorded.");
            engine.fail(e.to_string());
            return Ok(());
        }
        let total_units: usize = steps
            .iter()
            .map(|step| match step {
                StudioStep::Mark(lists) => lists.len(),
                StudioStep::MoveZ { .. } | StudioStep::ReturnZSurface => 1,
            })
            .sum::<usize>()
            .max(1);
        tracing::info!(
            "marking {}: {} steps ({} units)",
            firing.name,
            steps.len(),
            total_units
        );
        let engine = &self.engine;
        let mut done_units = 0usize;
        let mut current_axis = surface_axis;
        let mut last_finished = 0usize;
        let mut last_begun = 0usize;
        let mut result: Result<(), Fault> = Ok(());

        for step in &steps {
            match step {
                StudioStep::Mark(step_lists) => {
                    let taken = Cell::new(0);
                    let mut sent = 0;
                    let work = step_lists.iter().map(|list| {
                        taken.set(taken.get() + 1);
                        Ok(list.clone())
                    });
                    let step_res = run(&mut s.link, work, mode, &mut s.store, |status| {
                        supervise_step(
                            &mut lock(engine),
                            status,
                            step_lists,
                            taken.get(),
                            &mut sent,
                            done_units,
                            total_units,
                            Instant::now(),
                        )
                    });
                    let after = |lists_done: usize| match lists_done {
                        0 => 0,
                        n => step_lists[n - 1].finished,
                    };
                    match step_res {
                        Ok(_) => {
                            last_finished = after(step_lists.len());
                            last_begun = last_finished;
                            done_units += step_lists.len();
                        }
                        Err(e) => {
                            last_finished = after(sent.saturating_sub(1));
                            last_begun = if sent == 0 { 0 } else { after(sent) + 1 };
                            result = Err(e);
                            break;
                        }
                    }
                }
                StudioStep::MoveZ { pulses } => {
                    let pulses = *pulses;
                    if pulses == 0 {
                        done_units += 1;
                        continue;
                    }
                    tracing::info!(
                        "Z step: {:+} pulses ({:+.3} mm)",
                        pulses,
                        f64::from(pulses) / Z_PULSES_PER_MM
                    );
                    lock(engine).begin_z_move();
                    let z_res = move_z(
                        &mut s.link,
                        pulses,
                        firing.ignore_door,
                        &mut s.store,
                        |status| {
                            let now = Instant::now();
                            let mut e = lock(engine);
                            e.inputs(status, now);
                            if let Some(by) = e.stop_request(now) {
                                return Err(Fault::Stopped(by));
                            }
                            Ok(Next::Go)
                        },
                    );
                    match z_res {
                        Ok(axis) => {
                            current_axis = axis;
                            done_units += 1;
                            let mut e = lock(engine);
                            e.end_z_move(axis);
                            e.progress(false, done_units as f32 / total_units as f32, 0);
                        }
                        Err(e) => {
                            lock(engine).end_z_move(current_axis);
                            result = Err(e);
                            break;
                        }
                    }
                }
                StudioStep::ReturnZSurface => {
                    let return_pulses = match i32::try_from(current_axis - surface_axis) {
                        Ok(p) => p,
                        Err(_) => {
                            result = Err(Fault::Check("Z return delta overflow".into()));
                            break;
                        }
                    };
                    if return_pulses == 0 {
                        done_units += 1;
                        continue;
                    }
                    tracing::info!(
                        "returning Z to work surface: {:+} pulses ({:+.3} mm)",
                        return_pulses,
                        f64::from(return_pulses) / Z_PULSES_PER_MM
                    );
                    lock(engine).begin_z_move();
                    let z_res = move_z(
                        &mut s.link,
                        return_pulses,
                        firing.ignore_door,
                        &mut s.store,
                        |status| {
                            let now = Instant::now();
                            let mut e = lock(engine);
                            e.inputs(status, now);
                            if let Some(by) = e.stop_request(now) {
                                return Err(Fault::Stopped(by));
                            }
                            Ok(Next::Go)
                        },
                    );
                    match z_res {
                        Ok(axis) => {
                            current_axis = axis;
                            done_units += 1;
                            let mut e = lock(engine);
                            e.end_z_move(axis);
                            e.progress(false, done_units as f32 / total_units as f32, 0);
                        }
                        Err(e) => {
                            lock(engine).end_z_move(current_axis);
                            result = Err(e);
                            break;
                        }
                    }
                }
            }
        }
        s.pedal = Pedal::default();
        let now = Instant::now;
        match result {
            Ok(_) => {
                // The job is saved first. The other way round, a crash in between would
                // offer the same pieces again.
                if lock(engine).marked(firing, last_finished, last_finished, None, now()) {
                    s.store.settle()?;
                }
                s.store.log("marked", &firing.name)
            }
            Err(e) => {
                tracing::error!("marking was interrupted: {e}");
                let z_offset_mm = (surface_axis - current_axis) as f64 / Z_PULSES_PER_MM;
                let note = serde_json::json!({
                    "shot": firing.name,
                    "error": e.to_string(),
                    "z_offset_mm": z_offset_mm,
                });
                let logged = s.store.log("interrupted", note);
                {
                    let mut eng = lock(engine);
                    eng.marked(firing, last_finished, last_begun, Some(&e), now());
                    if current_axis != surface_axis {
                        eng.notify(
                            Level::Warning,
                            format!(
                                "Z head left {:+.2} mm from starting work surface (not auto-moved on stop).",
                                z_offset_mm
                            ),
                        );
                    }
                }
                logged?;
                if lost(&e) {
                    Err(e)
                } else {
                    Ok(())
                }
            }
        }
    }
}
