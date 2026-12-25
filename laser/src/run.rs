//! Running lists on the controller, one at a time, watching it throughout.

use crate::link::{Inputs, Link, Status};
use crate::records::List;
use crate::store::Sequence;
use crate::{require, Fault};
use std::time::{Duration, Instant};

const EMPTY_CACHE: u32 = 32767;
const OUTPUTS: u32 = 0x0300_0000;
const AXES_STILL: u32 = 0xcc00_0f00;
const AXES_BUSY: u32 = 0xdc00_0f00;
const RUNNING: u8 = 3;
const MARKING: u8 = 4;
/// How far over its planned time a list may run.
const GRACE: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Red pointer only. The door, pedal and head may move freely.
    Pointer,
    Mark {
        ignore_door: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Complete,
    /// The caller asked to finish early.
    Early,
}

/// What the caller wants after seeing a status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Go,
    /// Finish the current list, but send no other one yet.
    Hold,
    /// End the run early.
    End,
}

fn guard(s: &Status, mode: Mode, running: bool) -> Result<(), Fault> {
    if let Mode::Mark { ignore_door } = mode {
        if s.inputs.pedal_down() {
            return Err(Fault::Stopped("the pedal".into()));
        }
        if s.inputs.door_open() && !ignore_door {
            return Err(Fault::Stopped("the door".into()));
        }
        require(s.inputs.resting(ignore_door), "a machine button was used")?;
    }
    require(s.outputs == OUTPUTS, "controller outputs changed")?;
    require(s.device_flags == 0, "unexpected device flags")?;
    let pointer = mode == Mode::Pointer;
    require(
        s.axis_flags == AXES_STILL || (running && pointer && s.axis_flags == AXES_BUSY),
        "unexpected axis flags",
    )?;
    let known = match s.state {
        0 | 2 => running || s.state == 0,
        1 => running || s.idle == 1,
        RUNNING => running && s.idle <= 1,
        MARKING => running && !pointer && s.idle <= 1,
        _ => false,
    };
    require(known, format!("controller state {}/{}", s.state, s.idle))
}

/// Confirms the controller is at rest and safe to start.
pub fn preflight(link: &mut Link, mode: Mode) -> Result<Status, Fault> {
    let s = link.status()?;
    guard(&s, mode, false)?;
    require(s.cache == EMPTY_CACHE, "controller cache not empty")?;
    Ok(s)
}

/// Resets the controller and sees that it came to rest. Anything else means the state of
/// the laser is unknown, so it always counts as a lost connection.
pub fn stop(link: &mut Link) -> Result<(), Fault> {
    let state = link.reset().and_then(|()| link.status());
    match state {
        Ok(s) if s.state <= 1 && s.idle == 1 => Ok(()),
        Ok(s) => Err(Fault::Usb(format!(
            "the controller did not stop, state {}/{}",
            s.state, s.idle
        ))),
        Err(e) => Err(Fault::Usb(format!(
            "the controller did not confirm a stop: {e}"
        ))),
    }
}

/// Sends lists until they run out. `watch` sees every status and decides whether to go on.
/// Nothing here limits how long it may hold. The controller is reset on every way out.
pub fn run(
    link: &mut Link,
    lists: impl IntoIterator<Item = Result<List, Fault>>,
    mode: Mode,
    sequence: &mut dyn Sequence,
    mut watch: impl FnMut(&Status) -> Result<Next, Fault>,
) -> Result<Ended, Fault> {
    let before = preflight(link, mode)?;
    let result = run_lists(link, lists, mode, sequence, &mut watch, before.axis);
    match (result, stop(link)) {
        (result, Ok(())) => result,
        (Ok(_), Err(reset)) => Err(reset),
        (Err(e), Err(reset)) => Err(Fault::Usb(format!("{e}, and then {reset}"))),
    }
}

fn run_lists(
    link: &mut Link,
    lists: impl IntoIterator<Item = Result<List, Fault>>,
    mode: Mode,
    sequence: &mut dyn Sequence,
    watch: &mut impl FnMut(&Status) -> Result<Next, Fault>,
    axis: i64,
) -> Result<Ended, Fault> {
    let mut check = |link: &mut Link, running: bool| -> Result<(Status, Next), Fault> {
        let s = link.status()?;
        guard(&s, mode, running)?;
        require(mode == Mode::Pointer || s.axis == axis, "the head moved")?;
        let next = watch(&s)?;
        Ok((s, next))
    };
    let resting = |s: &Status| {
        require(
            (s.state, s.idle, s.cache) == (RUNNING, 1, EMPTY_CACHE),
            "controller not idle between lists",
        )
    };
    link.reset()?;
    std::thread::sleep(Duration::from_millis(10));
    link.clear()?;
    let (s, next) = check(link, false)?;
    require(s.cache == EMPTY_CACHE, "controller cache not empty")?;
    if next == Next::End {
        return Ok(Ended::Early);
    }
    link.require_no_receipt()?;
    link.start()?;
    std::thread::sleep(Duration::from_millis(1));
    for list in lists {
        let list = list?;
        require(
            mode != Mode::Pointer || list.is_dark(),
            "a pointer list would use the laser",
        )?;
        // Taken before the last look, so nothing slow sits between that and sending.
        let number = sequence.next()?;
        loop {
            let (s, next) = check(link, true)?;
            if next == Next::End {
                return Ok(Ended::Early);
            }
            resting(&s)?;
            if next == Next::Go {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let sent = Instant::now();
        link.submit(&list.body, number)?;
        let planned = Duration::from_secs_f64(list.seconds);
        let (mut busy, mut idle) = (false, 0);
        while idle < 2 {
            let (s, next) = check(link, true)?;
            if next == Next::End {
                return Ok(Ended::Early);
            }
            let elapsed = sent.elapsed();
            require(
                matches!(s.state, RUNNING | MARKING),
                "controller left run state",
            )?;
            require(elapsed < planned + GRACE, "list did not finish in time")?;
            busy |= s.idle == 0;
            let rested = s.state == RUNNING
                && s.idle == 1
                && (busy || elapsed > planned + Duration::from_millis(50));
            idle = if rested { idle + 1 } else { 0 };
            std::thread::sleep(Duration::from_millis(3));
        }
    }
    // An unread list would still show in the cache.
    resting(&check(link, true)?.0)?;
    Ok(Ended::Complete)
}

fn guard_z(s: &Status, ignore_door: bool, running: bool) -> Result<(), Fault> {
    if s.inputs.pedal_down() {
        return Err(Fault::Stopped("the pedal".into()));
    }
    if s.inputs.door_open() && !ignore_door {
        return Err(Fault::Stopped("the door".into()));
    }
    require(s.inputs.resting(ignore_door), "a machine button was used")?;
    require(s.outputs == OUTPUTS, "controller outputs changed")?;
    require(s.device_flags == 0, "unexpected device flags")?;
    require(
        s.axis_flags == AXES_STILL || (running && s.axis_flags == AXES_BUSY),
        "unexpected axis flags",
    )?;
    let known = match s.state {
        0 | 2 => running || s.state == 0,
        1 => running || s.idle == 1,
        RUNNING => running && s.idle <= 1,
        _ => false,
    };
    require(known, format!("controller state {}/{}", s.state, s.idle))
}

/// Moves the Z head by `pulses` (`800` pulses/mm; positive = UP away from bed, negative = DOWN
/// into workpiece) as an isolated dark command with UV strictly off.
///
/// Returns the settled controller `axis` counter after the move completes.
pub fn move_z(
    link: &mut Link,
    pulses: i32,
    ignore_door: bool,
    sequence: &mut dyn Sequence,
    mut watch: impl FnMut(&Status) -> Result<Next, Fault>,
) -> Result<i64, Fault> {
    let before = preflight(link, Mode::Mark { ignore_door })?;
    if pulses == 0 {
        return Ok(before.axis);
    }
    let (body, seconds) = crate::records::z_move(pulses)?;
    let expected_axis = before.axis - i64::from(pulses);
    let result = move_z_inner(
        link,
        &body,
        pulses.unsigned_abs(),
        seconds,
        before.axis,
        ignore_door,
        sequence,
        &mut watch,
    );
    match (result, stop(link)) {
        (Ok(_), Ok(())) => {
            std::thread::sleep(Duration::from_millis(60));
            let after = link.status()?;
            guard_z(&after, ignore_door, false)?;
            require(
                (after.axis - expected_axis).abs() <= 16,
                format!(
                    "Z move ended at {} instead of expected {}",
                    after.axis, expected_axis
                ),
            )?;
            Ok(after.axis)
        }
        (Ok(_), Err(reset)) => Err(reset),
        (Err(e), Ok(())) => Err(e),
        (Err(e), Err(reset)) => Err(Fault::Usb(format!("{e}, and then {reset}"))),
    }
}

#[allow(clippy::too_many_arguments)]
fn move_z_inner(
    link: &mut Link,
    body: &[u8],
    count: u32,
    seconds: f64,
    before_axis: i64,
    ignore_door: bool,
    sequence: &mut dyn Sequence,
    watch: &mut impl FnMut(&Status) -> Result<Next, Fault>,
) -> Result<i64, Fault> {
    let mut check = |link: &mut Link, running: bool| -> Result<(Status, Next), Fault> {
        let s = link.status()?;
        guard_z(&s, ignore_door, running)?;
        let next = watch(&s)?;
        Ok((s, next))
    };
    link.reset()?;
    std::thread::sleep(Duration::from_millis(10));
    link.clear()?;
    let (s, next) = check(link, false)?;
    require(s.cache == EMPTY_CACHE, "controller cache not empty")?;
    require(s.axis == before_axis, "Z moved before command")?;
    if next == Next::End {
        return Err(Fault::Stopped("cancelled".into()));
    }
    link.require_no_receipt()?;
    link.start()?;
    std::thread::sleep(Duration::from_millis(1));
    let (s, next) = check(link, true)?;
    require(
        (s.state, s.idle, s.cache) == (RUNNING, 1, EMPTY_CACHE) && s.axis == before_axis,
        "controller not idle before Z move",
    )?;
    if next == Next::End {
        return Err(Fault::Stopped("cancelled".into()));
    }
    let number = sequence.next()?;
    let started = Instant::now();
    link.submit(body, number)?;
    let deadline = Duration::from_secs_f64((seconds + 2.5).max(2.0));
    let mut prev_moved = 0u64;
    let mut settled = 0u32;
    loop {
        let (s, next) = check(link, true)?;
        if next == Next::End {
            return Err(Fault::Stopped("cancelled".into()));
        }
        let moved = (s.axis - before_axis).unsigned_abs();
        require(
            moved <= u64::from(count) + 16,
            "Z axis travelled further than requested",
        )?;
        let done = s.state <= 1 || (s.state == RUNNING && s.idle == 1);
        let stationary = done && s.axis_flags == AXES_STILL && moved > 0;
        settled = if stationary && moved == prev_moved {
            settled + 1
        } else {
            u32::from(stationary)
        };
        prev_moved = moved;
        let elapsed = started.elapsed();
        if settled >= 2 && elapsed >= Duration::from_millis(80) {
            return Ok(s.axis);
        }
        require(elapsed < deadline, "Z move did not finish in time")?;
        std::thread::sleep(Duration::from_millis(12));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PedalEvent {
    Pressed,
    Released,
}

/// Turns pedal readings into presses and releases, each seen twice in a row. A pedal that
/// is already down when watching starts has to come up before anything counts.
#[derive(Debug, Default)]
pub struct Pedal {
    down: u32,
    up: u32,
    rested: bool,
    held: bool,
}

impl Pedal {
    pub fn update(&mut self, inputs: Inputs) -> Option<PedalEvent> {
        if inputs.pedal_down() {
            self.up = 0;
            self.down += 1;
            if self.down == 2 && self.rested {
                self.rested = false;
                self.held = true;
                return Some(PedalEvent::Pressed);
            }
        } else {
            self.down = 0;
            self.up += 1;
            if self.up == 2 {
                self.rested = true;
                if std::mem::take(&mut self.held) {
                    return Some(PedalEvent::Released);
                }
            }
        }
        None
    }
}
