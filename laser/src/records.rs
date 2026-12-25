//! Byte records understood by the controller, and the lists built from them.
//!
//! Layouts match the vendor software's own output, which `tests/records.rs` checks.

use crate::{require, Fault};
use serde::{Deserialize, Serialize};
use shared::{LaserPen, Point};

/// Half of the 70 mm lens work area.
pub const FIELD_MM: f64 = 35.0;
const FULL_SCALE_MM: f64 = 90.0;
const JUMP_MM_S: f64 = 1000.0;
const JUMP_SETTLE_US: u32 = 300;
const SHUT_DELAY_US: u32 = 100;
/// Longest single line, well inside the 16 bit microsecond field.
const MAX_LINE_US: f64 = 50_000.0;
/// Jumps across the field go in two legs above this, for the same reason.
const MAX_JUMP_US: f64 = 60_000.0;
const MAX_LIST_BYTES: usize = 500;
const MAX_STROKES: usize = 8;
const LIST_US: u32 = 200_000;
const MAX_LIST_US: u32 = 250_000;
/// Travel and mark records that fit in a list next to its settings and the way home.
const MAX_MOVES: usize = 20;
/// Jumps slower than this get lists of their own.
const MAX_LEGS_US: f64 = 2.0 * MAX_JUMP_US;
const POINTER_MM_S: f64 = 80.0;
const POINTER_STEP_US: u32 = 45_000;
const POINTER_STEPS: usize = 4;

/// Z-axis pulses per millimetre on the Omni X (`pitchPulse=3200`, `screwPitch=4`, `gearRatio=1`).
pub const Z_PULSES_PER_MM: f64 = 800.0;
/// Gentle Z cruise speed used for automated cut stepping (800 pulses/s = 1.0 mm/s).
pub const Z_SPEED_MM_S: f64 = 1.0;
/// Maximum permitted total Z travel in a single automated cut job (mm).
pub const Z_MAX_TRAVEL_MM: f64 = 25.0;
pub const Z_MAX_PULSES: u32 = 20_000;

pub(crate) const TRAVEL: u16 = 0x241;
pub(crate) const MARK: u16 = 0x245;
pub(crate) const LASER_GATE: u16 = 0x210;
pub(crate) const RED: u16 = 0x212;
pub(crate) const AXIS_MOVE: u16 = 0x3a0;
const LENS: u16 = 0x221;
const PREIONISATION: u16 = 0x21b;
const DELAY: u16 = 0xa00;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pen {
    pub speed_mm_s: f64,
    pub khz: f64,
    pub q_us: f64,
}

/// One straight line in commanded galvo millimetres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    pub from: Point,
    pub to: Point,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub pen: Pen,
    pub strokes: Vec<Stroke>,
}

/// One pass of a Studio job, in commanded galvo millimetres.
#[derive(Debug, Clone, PartialEq)]
pub struct StudioGroup {
    pub pen: LaserPen,
    pub strokes: Vec<Stroke>,
    /// Marked after the strokes. The first point comes again at the end of a closed one.
    pub polylines: Vec<Vec<Point>>,
    /// Dark time after every repetition.
    pub cooldown_ms: u32,
}

impl StudioGroup {
    /// Every line in the order it is marked. Repetitions go over the same ones again.
    pub fn lines(&self) -> impl Iterator<Item = Stroke> + '_ {
        let sides = self.polylines.iter().flat_map(|p| {
            p.windows(2).map(|w| Stroke {
                from: w[0],
                to: w[1],
            })
        });
        self.strokes.iter().copied().chain(sides)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct List {
    pub body: Vec<u8>,
    pub seconds: f64,
    /// Strokes of the whole job that are complete once this list has run. Of a Studio job,
    /// lines that the first repetition is done with.
    pub finished: usize,
}

impl List {
    /// Nothing in it can switch the laser on.
    pub fn is_dark(&self) -> bool {
        let known: usize = parse(&self.body).iter().map(|r| r.1.len() + 4).sum();
        known == self.body.len()
            && parse(&self.body).iter().all(|&(op, data)| match op {
                LASER_GATE => data[0] == 0,
                RED | LENS | PREIONISATION | DELAY | TRAVEL => true,
                _ => false,
            })
    }
}

pub fn record(op: u16, body: &[u8]) -> Vec<u8> {
    let mut r = op.to_be_bytes().to_vec();
    r.push(4 + body.len() as u8);
    r.push(0);
    r.extend_from_slice(body);
    r
}

fn coord(v: f64) -> Result<u16, Fault> {
    // The negated comparison also refuses NaN.
    require(v.abs() <= FIELD_MM, "point outside the laser field")?;
    Ok((32768.0 + v * 65535.0 / FULL_SCALE_MM + 0.5).floor() as u16)
}

pub(crate) fn to_mm(raw: u16) -> f64 {
    (f64::from(raw) - 32768.0) * FULL_SCALE_MM / 65535.0
}

pub fn point(op: u16, p: Point, us: u32, delay: u32) -> Result<Vec<u8>, Fault> {
    let time = u16::try_from(us)
        .ok()
        .filter(|&t| t > 0)
        .ok_or_else(|| Fault::Check("line time out of range".into()))?;
    let delay = u16::try_from(delay).map_err(|_| Fault::Check("delay out of range".into()))?;
    let mut b = Vec::with_capacity(14);
    b.extend(time.to_be_bytes());
    b.extend(delay.to_be_bytes());
    for v in [p.x, p.y] {
        b.push(0);
        b.extend(coord(v)?.to_be_bytes());
    }
    b.extend([0; 4]);
    Ok(record(op, &b))
}

pub fn red(on: bool) -> Vec<u8> {
    record(RED, &[u8::from(on), 0])
}
pub fn lens() -> Vec<u8> {
    record(LENS, &[255, 255, 255, 255, 1, 0, 0, 0])
}
pub fn preionisation_off() -> Vec<u8> {
    record(PREIONISATION, &[0; 8])
}
pub fn laser_gate(on: bool) -> Vec<u8> {
    record(LASER_GATE, &[u8::from(on), 0, 0, 0])
}
pub fn light_delay() -> Vec<u8> {
    record(0x208, &[0; 4])
}
pub fn analogue_off() -> Vec<u8> {
    record(0x21a, &[0; 16])
}
pub fn delay(us: u32) -> Vec<u8> {
    record(DELAY, &(2 * us).to_be_bytes())
}

pub fn pulse(khz: f64, us: f64) -> Result<Vec<u8>, Fault> {
    require(
        (20.0..=200.0).contains(&khz) && us >= 1.0 && us <= 1000.0 / khz - 1.0,
        "pulse outside the source range",
    )?;
    let period = (48_000.0 / khz + 0.5).floor() as u32;
    let width = (48.0 * us + 0.5).floor() as u32;
    let mut b = vec![1, 0];
    for v in [period, 0, width, 0, 0] {
        b.extend(v.to_be_bytes());
    }
    b.extend([0; 4]);
    Ok(record(0x218, &b))
}

fn micros(a: Point, b: Point, speed: f64) -> u32 {
    ((a.distance(b) * 1e6 / speed + 0.5) as u32).max(1)
}

/// Cuts lines that would take too long for one record. The flag is set on the piece that
/// completes its line.
fn split(strokes: &[Stroke], speed: f64) -> Vec<(Stroke, bool)> {
    let longest = speed * MAX_LINE_US / 1e6;
    let mut out = Vec::with_capacity(strokes.len());
    for s in strokes {
        let n = (s.from.distance(s.to) / longest).ceil().max(1.0) as usize;
        let at = |i: usize| {
            let t = i as f64 / n as f64;
            Point::new(
                s.from.x + (s.to.x - s.from.x) * t,
                s.from.y + (s.to.y - s.from.y) * t,
            )
        };
        out.extend((0..n).map(|i| {
            let piece = Stroke {
                from: at(i),
                to: at(i + 1),
            };
            (piece, i + 1 == n)
        }));
    }
    out
}

/// Everything a marking list says before its first move.
fn opening(khz: f64, q_us: f64) -> Result<Vec<u8>, Fault> {
    let mut body = [red(false), lens(), preionisation_off(), light_delay()].concat();
    body.extend(pulse(khz, q_us)?);
    body.extend(analogue_off());
    body.extend(laser_gate(true));
    Ok(body)
}

struct Move {
    op: u16,
    to: Point,
    us: u32,
    delay: u32,
}

/// Lists under construction for a Studio job.
struct Studio {
    out: Vec<List>,
    pen: LaserPen,
    /// The list being filled, how long it takes and how many separate lines it has.
    moves: Vec<Move>,
    us: u32,
    starts: usize,
    here: Point,
    finished: usize,
}

impl Studio {
    /// Ends the list, dark. The last one of a job takes the mirrors home.
    fn close(&mut self, home: bool) -> Result<(), Fault> {
        let Some(last) = self.moves.last_mut() else {
            return Ok(());
        };
        // A chain cut here ends like any other line.
        self.us -= last.delay;
        last.delay = self.pen.mark_end_delay_us;
        self.us += last.delay;
        let mut body = opening(self.pen.khz, self.pen.q_us)?;
        for m in self.moves.drain(..) {
            body.extend(point(m.op, m.to, m.us, m.delay)?);
        }
        body.extend(laser_gate(false));
        body.extend(delay(1));
        if home {
            let us = micros(self.here, Point::default(), JUMP_MM_S).max(5000);
            body.extend(point(TRAVEL, Point::default(), us, 200)?);
            self.us += us + 200;
        }
        self.out.push(finish(body, self.us, self.finished)?);
        (self.us, self.starts) = (0, 0);
        Ok(())
    }

    /// Only moves the mirrors, or waits where they are, in lists of their own.
    fn dark(&mut self, to: Point, us: u32) -> Result<(), Fault> {
        self.close(false)?;
        let steps = us.div_ceil(MAX_JUMP_US as u32).max(1);
        let from = self.here;
        let path: Vec<(Point, u32)> = (1..=steps)
            .map(|i| {
                let t = f64::from(i) / f64::from(steps);
                let p = Point::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
                (p, us.div_ceil(steps))
            })
            .collect();
        for steps in path.chunks(3) {
            self.out.push(List {
                finished: self.finished,
                ..moving(steps, false)?
            });
        }
        self.here = to;
        Ok(())
    }

    /// Marks one straight piece. Unless it continues the one before, it needs a jump.
    fn line(&mut self, piece: Stroke, continues: bool, delay: u32) -> Result<(), Fault> {
        let pen = self.pen;
        let line = micros(piece.from, piece.to, pen.speed_mm_s);
        let end = delay.max(pen.mark_end_delay_us);
        if !(continues && !self.moves.is_empty() && self.room(1, 0, line + end)) {
            let mut jump = micros(self.here, piece.from, pen.jump_mm_s);
            if f64::from(jump) > MAX_LEGS_US {
                self.dark(piece.from, jump)?;
                jump = 1;
            }
            let legs = 1 + usize::from(f64::from(jump) > MAX_JUMP_US);
            let step = jump + pen.jump_delay_us + line + end;
            if !self.room(legs + 1, 1, step) {
                self.close(false)?;
            }
            let mut last_leg = jump;
            if legs == 2 {
                let (a, b) = (self.here, piece.from);
                last_leg = jump / 2;
                self.go(
                    TRAVEL,
                    Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0),
                    jump - last_leg,
                    0,
                );
            }
            self.go(TRAVEL, piece.from, last_leg, pen.jump_delay_us);
            self.starts += 1;
        }
        self.go(MARK, piece.to, line, delay);
        Ok(())
    }

    fn room(&self, moves: usize, starts: usize, us: u32) -> bool {
        self.moves.is_empty()
            || (self.moves.len() + moves <= MAX_MOVES
                && self.starts + starts <= MAX_STROKES
                && self.us + us <= LIST_US)
    }

    fn go(&mut self, op: u16, to: Point, us: u32, delay: u32) {
        self.moves.push(Move { op, to, us, delay });
        self.us += us + delay;
        self.here = to;
    }
}

/// Lists for a Studio job, group by group, that park the mirrors at the centre. Polylines are
/// marked without a break at their corners when the pen asks for that, except where a list
/// ends. Discrete lines come out exactly as [`marking`] sends them.
pub fn marking_studio(groups: &[StudioGroup]) -> Result<Vec<List>, Fault> {
    let mut s = Studio {
        out: Vec::new(),
        pen: LaserPen::default(),
        moves: Vec::new(),
        us: 0,
        starts: 0,
        here: Point::default(),
        finished: 0,
    };
    for (n, group) in groups.iter().enumerate() {
        let pen = group.pen;
        pen.validate().map_err(Fault::Check)?;
        require(
            pen.laser_on_delay_us == 0,
            "this controller's laser-on delay is not known well enough to use",
        )?;
        require(
            group.lines().next().is_some() && group.polylines.iter().all(|p| p.len() > 1),
            "a pass with nothing to mark",
        )?;
        s.pen = pen;
        let (strokes, chains) = if pen.continuous_polylines {
            (group.strokes.clone(), &group.polylines[..])
        } else {
            (group.lines().collect(), &[][..])
        };
        let strokes = split(&strokes, pen.speed_mm_s);
        for pass in 0..pen.passes {
            let done = |s: &mut Studio, completes: bool| {
                s.finished += usize::from(completes && pass == 0);
            };
            for &(piece, completes) in &strokes {
                s.line(piece, false, pen.mark_end_delay_us)?;
                done(&mut s, completes);
            }
            for chain in chains {
                let sides: Vec<Stroke> = chain
                    .windows(2)
                    .map(|w| Stroke {
                        from: w[0],
                        to: w[1],
                    })
                    .collect();
                let pieces = split(&sides, pen.speed_mm_s);
                for (i, &(piece, completes)) in pieces.iter().enumerate() {
                    let delay = match (i + 1 == pieces.len(), completes) {
                        (true, _) => pen.mark_end_delay_us,
                        (_, true) => pen.corner_delay_us,
                        // The middle of a side.
                        _ => 0,
                    };
                    s.line(piece, i > 0, delay)?;
                    done(&mut s, completes);
                }
            }
            let last = n + 1 == groups.len() && pass + 1 == pen.passes;
            s.close(last)?;
            if !last && group.cooldown_ms > 0 {
                s.dark(s.here, group.cooldown_ms.saturating_mul(1000))?;
            }
        }
    }
    Ok(s.out)
}

/// Lists that mark every group in order and park the mirrors at the centre.
pub fn marking(groups: &[Group]) -> Result<Vec<List>, Fault> {
    let mut out = Vec::new();
    let mut here = Point::default();
    let mut finished = 0;
    for (n, group) in groups.iter().enumerate() {
        let pen = group.pen;
        require(
            (100.0..=1000.0).contains(&pen.speed_mm_s) && !group.strokes.is_empty(),
            "unusable pen or empty group",
        )?;
        let strokes = split(&group.strokes, pen.speed_mm_s);
        let mut rest = &strokes[..];
        while !rest.is_empty() {
            let mut body = opening(pen.khz, pen.q_us)?;
            let (mut us, mut used) = (0, 0);
            for (s, completes) in rest.iter().take(MAX_STROKES) {
                let jump = micros(here, s.from, JUMP_MM_S);
                let line = micros(s.from, s.to, pen.speed_mm_s);
                let step = jump + JUMP_SETTLE_US + line + SHUT_DELAY_US;
                if used > 0 && us + step > LIST_US {
                    break;
                }
                let mut last_leg = jump;
                if f64::from(jump) > MAX_JUMP_US {
                    let middle = Point::new((here.x + s.from.x) / 2.0, (here.y + s.from.y) / 2.0);
                    last_leg = jump / 2;
                    body.extend(point(TRAVEL, middle, jump - last_leg, 0)?);
                }
                body.extend(point(TRAVEL, s.from, last_leg, JUMP_SETTLE_US)?);
                body.extend(point(MARK, s.to, line, SHUT_DELAY_US)?);
                us += step;
                used += 1;
                finished += usize::from(*completes);
                here = s.to;
            }
            rest = &rest[used..];
            body.extend(laser_gate(false));
            body.extend(delay(1));
            if rest.is_empty() && n + 1 == groups.len() {
                let home = micros(here, Point::default(), JUMP_MM_S).max(5000);
                body.extend(point(TRAVEL, Point::default(), home, 200)?);
                us += home + 200;
            }
            out.push(finish(body, us, finished)?);
        }
    }
    Ok(out)
}

/// A list that only moves the mirrors. Each step is a point and its travel time.
pub fn moving(steps: &[(Point, u32)], pointer: bool) -> Result<List, Fault> {
    let mut body = [red(pointer), lens(), preionisation_off()].concat();
    for &(p, us) in steps {
        body.extend(point(TRAVEL, p, us, 1)?);
    }
    body.extend(laser_gate(false));
    body.extend(delay(1));
    finish(body, steps.iter().map(|s| s.1).sum(), 0)
}

/// The point `along` millimetres around a closed outline, and the length of the outline.
fn around(outline: &[Point], along: f64) -> (Point, f64) {
    let side = |i: usize| (outline[i], outline[(i + 1) % outline.len()]);
    let total: f64 = (0..outline.len())
        .map(|i| side(i).0.distance(side(i).1))
        .sum();
    let mut rest = if total > 0.0 { along % total } else { 0.0 };
    for i in 0..outline.len() {
        let (a, b) = side(i);
        let length = a.distance(b);
        if rest <= length && length > 0.0 {
            let t = rest / length;
            return (
                Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t),
                total,
            );
        }
        rest -= length;
    }
    (outline[0], total)
}

/// The next stretch of tracing a closed outline with the red pointer, laser off. `walked` is
/// how far along it the pointer has come, and carries over from list to list, since one loop
/// at a pace the eye can follow takes longer than a list may.
pub fn framing(polygon: &[Point], walked: &mut f64) -> Result<List, Fault> {
    require(!polygon.is_empty(), "no outline to trace")?;
    let steps: Vec<(Point, u32)> = (0..POINTER_STEPS)
        .map(|_| {
            *walked += POINTER_MM_S * f64::from(POINTER_STEP_US) / 1e6;
            let (p, total) = around(polygon, *walked);
            if *walked > total {
                *walked -= total;
            }
            (p, POINTER_STEP_US)
        })
        .collect();
    moving(&steps, true)
}

fn perimeter(outline: &[Point]) -> f64 {
    if outline.len() <= 1 {
        return 0.0;
    }
    (0..outline.len())
        .map(|i| outline[i].distance(outline[(i + 1) % outline.len()]))
        .sum()
}

fn locate_polygon(slots: &[f64], walked: f64) -> (usize, f64) {
    let mut rest = walked;
    for (idx, &slot) in slots.iter().enumerate() {
        if rest < slot || idx + 1 == slots.len() {
            return (idx, rest.min(slot));
        }
        rest -= slot;
    }
    (0, 0.0)
}

/// The next stretch of tracing one or more closed outlines with the red pointer, laser off.
/// For a single outline this behaves identically to [`framing`]. For multiple outlines, the red
/// diode blanks off while jumping rapidly between boxes so each individual box traces crisply.
pub fn framing_polygons(polygons: &[Vec<Point>], walked: &mut f64) -> Result<List, Fault> {
    require(!polygons.is_empty(), "no outline to trace")?;
    if polygons.len() == 1 {
        return framing(&polygons[0], walked);
    }
    for poly in polygons {
        require(!poly.is_empty(), "no outline to trace")?;
    }

    let step_mm = POINTER_MM_S * f64::from(POINTER_STEP_US) / 1e6;
    let slots: Vec<f64> = polygons.iter().map(|p| perimeter(p).max(step_mm)).collect();
    let total: f64 = slots.iter().sum();
    if !walked.is_finite() || total <= 0.0 {
        *walked = 0.0;
    } else {
        *walked = walked.rem_euclid(total);
    }

    let mut body = [red(true), lens(), preionisation_off()].concat();
    let mut us: u32 = 0;
    let (mut poly_idx, mut local_d) = locate_polygon(&slots, *walked);
    let mut emitted = 0usize;
    let footer_bytes = 16usize; // laser_gate(false) + delay(1)

    while emitted < POINTER_STEPS {
        let remaining = slots[poly_idx] - local_d;
        if remaining > step_mm + 1e-6 {
            let step_budget = POINTER_STEP_US + 1;
            if emitted > 0
                && (us + step_budget > LIST_US || body.len() + 18 + footer_bytes > MAX_LIST_BYTES)
            {
                break;
            }
            local_d += step_mm;
            *walked += step_mm;
            if *walked >= total {
                *walked -= total;
            }
            let next = around(&polygons[poly_idx], local_d).0;
            body.extend(point(TRAVEL, next, POINTER_STEP_US, 1)?);
            us += step_budget;
            emitted += 1;
        } else {
            // Finish closing the current box cleanly at corner 0, blank the red pointer,
            // jump fast to the next box's corner 0, then re-illuminate.
            let finish_us = ((remaining / POINTER_MM_S) * 1e6 + 0.5)
                .round()
                .clamp(1_000.0, f64::from(POINTER_STEP_US)) as u32;
            let next_idx = (poly_idx + 1) % polygons.len();
            let end_pt = polygons[poly_idx][0];
            let next_start = polygons[next_idx][0];
            let jump = micros(end_pt, next_start, JUMP_MM_S).max(2_000);
            let two_leg = f64::from(jump) > MAX_JUMP_US;
            let settle_start_us: u32 = 1_000;
            let transition_us = finish_us + 1 + jump + JUMP_SETTLE_US + settle_start_us + 1;
            let transition_bytes = 18 + 6 + if two_leg { 36 } else { 18 } + 6 + 18;

            if emitted > 0
                && (us + transition_us > MAX_LIST_US
                    || body.len() + transition_bytes + footer_bytes > MAX_LIST_BYTES)
            {
                break;
            }

            body.extend(point(TRAVEL, end_pt, finish_us, 1)?);
            body.extend(red(false));
            if two_leg {
                let mid = Point::new(
                    0.5 * (end_pt.x + next_start.x),
                    0.5 * (end_pt.y + next_start.y),
                );
                let leg2 = jump / 2;
                let leg1 = jump - leg2;
                body.extend(point(TRAVEL, mid, leg1, 0)?);
                body.extend(point(TRAVEL, next_start, leg2, JUMP_SETTLE_US)?);
            } else {
                body.extend(point(TRAVEL, next_start, jump, JUMP_SETTLE_US)?);
            }
            body.extend(red(true));
            body.extend(point(TRAVEL, next_start, settle_start_us, 1)?);
            us += transition_us;

            *walked = slots[..next_idx].iter().sum();
            poly_idx = next_idx;
            local_d = 0.0;
            emitted += 1;
        }
    }

    body.extend(laser_gate(false));
    body.extend(delay(1));
    finish(body, us, 0)
}

fn finish(body: Vec<u8>, us: u32, finished: usize) -> Result<List, Fault> {
    require(
        body.len() <= MAX_LIST_BYTES && us <= MAX_LIST_US,
        "list too large",
    )?;
    Ok(List {
        body,
        seconds: f64::from(us) / 1e6,
        finished,
    })
}

/// Splits a list into its records as (operation, data).
pub fn parse(mut body: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while body.len() >= 4 {
        let n = usize::from(body[2]);
        if n < 4 || n > body.len() {
            break;
        }
        out.push((u16::from_be_bytes([body[0], body[1]]), &body[4..n]));
        body = &body[n..];
    }
    out
}

/// End point of a travel or mark record.
pub fn target(data: &[u8]) -> Point {
    Point::new(
        to_mm(u16::from_be_bytes([data[5], data[6]])),
        to_mm(u16::from_be_bytes([data[8], data[9]])),
    )
}

/// Builds an isolated Z-axis move list (`0x03a0` paired-axis move + `1 ms` settle delay, UV off).
///
/// `pulses` uses the verified Omni X scaling (`800` pulses/mm):
/// - Positive `pulses` moves the head **UP** (away from the bed; controller `axis` decreases).
/// - Negative `pulses` moves the head **DOWN** (into the workpiece; controller `axis` increases).
///
/// Returns `(raw_list_body, estimated_seconds)`.
pub fn z_move(pulses: i32) -> Result<(Vec<u8>, f64), Fault> {
    let count = pulses.unsigned_abs();
    require(
        count > 0 && count <= Z_MAX_PULSES,
        "Z move outside safe 25 mm limit",
    )?;
    // Axis 1 is reversed on Omni X (`bRevRot = true`): bit 1 set (0x02) = UP, 0x00 = DOWN.
    let dir = if pulses > 0 { 2u8 } else { 0u8 };
    let mut payload = Vec::with_capacity(24);
    payload.push(dir);
    payload.push(0);
    payload.extend(0u32.to_be_bytes()); // axis 0 pulses (inactive)
    payload.extend(count.to_be_bytes()); // axis 1 (Z) pulses
    payload.extend(2000u16.to_be_bytes()); // axis 0 start pps (Studio default)
    payload.extend(10_000u16.to_be_bytes()); // axis 0 run pps (Studio default)
    payload.push(255); // axis 0 ramp ms (Studio default)
    payload.extend(0u16.to_be_bytes()); // axis 1 start pps (0)
    payload.extend(800u16.to_be_bytes()); // axis 1 run pps (1 mm/s)
    payload.push(100); // axis 1 ramp ms (100 ms)
    payload.extend(4800u16.to_be_bytes()); // axis 0 ramp pulses (Studio default)
    payload.extend(40u16.to_be_bytes()); // axis 1 ramp pulses (40)
    let mut body = record(AXIS_MOVE, &payload);
    body.extend(delay(1000));
    let seconds = f64::from(count) / (Z_PULSES_PER_MM * Z_SPEED_MM_S) + 0.12;
    Ok((body, seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walking_goes_all_the_way_around() {
        let square =
            [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)].map(|(x, y)| Point::new(x, y));
        assert_eq!(around(&square, 15.0), (Point::new(10.0, 5.0), 40.0));
        assert_eq!(around(&square, 35.0).0, Point::new(0.0, 5.0));
        assert_eq!(around(&square, 45.0).0, Point::new(5.0, 0.0));
    }

    #[test]
    fn z_move_matches_verified_omni_x_packet_layout() {
        // +100 pulses (+0.125 mm UP): dir=2, count=100, followed by 1 ms settle delay.
        let (up, sec_up) = z_move(100).unwrap();
        assert_eq!(up.len(), 36);
        assert!(sec_up > 0.2 && sec_up < 0.3);
        let expected_up: [u8; 36] = [
            0x03, 0xa0, 28, 0, // header
            2, 0, // dir = UP (bit 1), pad
            0, 0, 0, 0, // axis 0 pulses = 0
            0, 0, 0, 100, // axis 1 pulses = 100
            0x07, 0xd0, // 2000
            0x27, 0x10, // 10000
            255,  // 255
            0, 0, // 0
            0x03, 0x20, // 800
            100,  // 100 ms
            0x12, 0xc0, // 4800
            0x00, 0x28, // 40
            0x0a, 0x00, 8, 0, // delay header
            0, 0, 0x07, 0xd0, // 2 * 1000 = 2000
        ];
        assert_eq!(up.as_slice(), &expected_up);

        // -200 pulses (-0.250 mm DOWN): dir=0, count=200.
        let (down, _) = z_move(-200).unwrap();
        assert_eq!(down[4], 0);
        assert_eq!(
            u32::from_be_bytes([down[10], down[11], down[12], down[13]]),
            200
        );

        // Out-of-range moves are refused.
        assert!(z_move(0).is_err());
        assert!(z_move(25_000).is_err());
        assert!(z_move(-25_000).is_err());
    }
}
