//! The one thread that talks to the laser.

use crate::engine::{Engine, Firing, Task};
use crate::lock;
use laser::link::{Link, Status, Transport};
use laser::records::{framing_polygons, marking, moving, List};
use laser::run::{preflight, run, stop, Mode, Next, Pedal};
use laser::store::Store;
use laser::{profile, Fault};
use shared::{Level, Point};
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

const POINTER_MISSES: u32 = 10;

pub type Opener = Box<dyn FnMut() -> Result<Box<dyn Transport>, Fault> + Send>;

pub struct Laser {
    pub engine: Arc<Mutex<Engine>>,
    pub open: Opener,
    /// Compare the settings stored in the machine with what the driver assumes.
    pub check_profile: bool,
    pub state: PathBuf,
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
pub fn supervise(
    e: &mut Engine,
    status: &Status,
    lists: &[List],
    taken: usize,
    sent: &mut usize,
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
        let part = i as f32 / lists.len() as f32;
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

    fn fire(&self, s: &mut Session, firing: &Firing) -> Result<(), Fault> {
        let mode = Mode::Mark {
            ignore_door: firing.ignore_door,
        };
        // The pointer may have left the mirrors anywhere.
        let ready = moving(&[(Point::default(), 40_000)], false)
            .and_then(|centre| {
                let work = match &firing.studio {
                    Some(compiled) => compiled.lists.clone(),
                    None => marking(&firing.groups)?,
                };
                Ok((centre, work))
            })
            .and_then(|(centre, mut lists)| {
                lists.insert(0, centre);
                preflight(&mut s.link, mode)?;
                Ok(lists)
            });
        let lists: Vec<List> = match ready {
            Ok(lists) => lists,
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
        tracing::info!("marking {}: {} lists", firing.name, lists.len());
        let engine = &self.engine;
        let taken = Cell::new(0);
        let mut sent = 0;
        let work = lists.iter().map(|list| {
            taken.set(taken.get() + 1);
            Ok(list.clone())
        });
        let result = run(&mut s.link, work, mode, &mut s.store, |status| {
            supervise(
                &mut lock(engine),
                status,
                &lists,
                taken.get(),
                &mut sent,
                Instant::now(),
            )
        });
        s.pedal = Pedal::default();
        let after = |lists_done: usize| match lists_done {
            0 => 0,
            n => lists[n - 1].finished,
        };
        let now = Instant::now;
        match result {
            Ok(_) => {
                let all = after(lists.len());
                // The job is saved first. The other way round, a crash in between would
                // offer the same pieces again.
                if lock(engine).marked(firing, all, all, None, now()) {
                    s.store.settle()?;
                }
                s.store.log("marked", &firing.name)
            }
            Err(e) => {
                let begun = if sent == 0 { 0 } else { after(sent) + 1 };
                tracing::error!("marking was interrupted: {e}");
                let note = serde_json::json!({"shot": firing.name, "error": e.to_string()});
                let logged = s.store.log("interrupted", note);
                lock(engine).marked(
                    firing,
                    after(sent.saturating_sub(1)),
                    begun,
                    Some(&e),
                    now(),
                );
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
