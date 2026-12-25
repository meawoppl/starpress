//! A stand-in for the controller that runs lists in real time and remembers what was marked.

use crate::link::{wrap, Transport, COMMAND_IN, COMMAND_OUT, DATA_IN, DATA_OUT};
use crate::records::{parse, target, Stroke, AXIS_MOVE, LASER_GATE, MARK, RED, TRAVEL};
use crate::Fault;
use shared::Point;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const DEFAULT_AXIS: i64 = 173_264;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// Never finishes a list.
    Hang,
    /// Reports paused instead of marking.
    Paused,
    /// Asks for the list again.
    Resend,
    /// Vanishes after the first list.
    Unplugged,
    /// Moves the head after the first list.
    HeadMoves,
    /// Keeps running when told to stop.
    IgnoresReset,
}

#[derive(Debug)]
pub struct Bench {
    pub pedal_down: bool,
    pub door_open: bool,
    pub trouble: Option<Trouble>,
    /// Every line marked, commanded galvo millimetres.
    pub marks: Vec<Stroke>,
    /// Pointer or laser position at the end of the last list.
    pub here: Point,
    pub pointer_on: bool,
    /// Where the pointer has just been, the latest last. Empty while it is off.
    pub trail: Vec<Point>,
    pub lists: usize,
    /// True after a reset, until the next start.
    pub at_rest: bool,
    /// Current simulated Z head counter (`0x4000_0000 - raw`, decreases going UP, increases going DOWN).
    pub axis: i64,
    /// Signed Z-axis pulse moves executed (`+` = UP, `-` = DOWN).
    pub z_moves: Vec<i32>,
}

impl Default for Bench {
    fn default() -> Self {
        Self {
            pedal_down: false,
            door_open: false,
            trouble: None,
            marks: Vec::new(),
            here: Point::default(),
            pointer_on: false,
            trail: Vec::new(),
            lists: 0,
            at_rest: false,
            axis: DEFAULT_AXIS,
            z_moves: Vec::new(),
        }
    }
}

/// How many of the pointer's steps are remembered, about half a second of them.
const TRAIL: usize = 12;

impl Bench {
    fn point(&mut self, on: bool) {
        self.pointer_on = on;
        if !on {
            self.trail.clear();
        }
    }
}

#[derive(Clone, Default)]
pub struct SharedBench(Arc<Mutex<Bench>>);

impl SharedBench {
    pub fn lock(&self) -> MutexGuard<'_, Bench> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct SimBoard {
    bench: SharedBench,
    state: u8,
    marking: bool,
    z_moving: bool,
    until: Instant,
    commands: VecDeque<Vec<u8>>,
    receipts: VecDeque<Vec<u8>>,
}

impl SimBoard {
    pub fn new(bench: SharedBench) -> Self {
        Self {
            bench,
            state: 1,
            marking: false,
            z_moving: false,
            until: Instant::now(),
            commands: VecDeque::new(),
            receipts: VecDeque::new(),
        }
    }

    fn accept_list(&mut self, packet: &[u8]) -> Result<(), Fault> {
        let mut bench = self.bench.lock();
        if bench.trouble == Some(Trouble::Unplugged) && bench.lists == 1 {
            return Err(Fault::Usb("device gone".into()));
        }
        bench.lists += 1;
        let (mut us, mut gate) = (0u64, false);
        self.marking = false;
        self.z_moving = false;
        for (op, data) in parse(&packet[6..packet.len() - 2]) {
            match op {
                LASER_GATE => gate = data[0] == 1,
                RED => bench.point(data[0] == 1),
                AXIS_MOVE if data.len() >= 10 => {
                    let dir = data[0];
                    let count = u32::from_be_bytes([data[6], data[7], data[8], data[9]]);
                    let signed = if (dir & 2) != 0 {
                        count as i32
                    } else {
                        -(count as i32)
                    };
                    // Positive (UP) decreases axis counter; negative (DOWN) increases axis counter.
                    bench.axis -= i64::from(signed);
                    bench.z_moves.push(signed);
                    self.z_moving = true;
                    // Simulate compact Z travel duration (fast in tests, still shows AXES_BUSY).
                    us += (u64::from(count) * 200).clamp(40_000, 180_000);
                }
                TRAVEL | MARK => {
                    let to = target(data);
                    if op == MARK && gate {
                        let from = bench.here;
                        bench.marks.push(Stroke { from, to });
                        self.marking = true;
                    }
                    bench.here = to;
                    if bench.pointer_on {
                        let extra = (bench.trail.len() + 1).saturating_sub(TRAIL);
                        bench.trail.drain(..extra);
                        bench.trail.push(to);
                    }
                    us += u64::from(u16::from_be_bytes([data[0], data[1]]))
                        + u64::from(u16::from_be_bytes([data[2], data[3]]));
                }
                _ => {}
            }
        }
        self.until = Instant::now() + Duration::from_micros(us);
        let tag = if bench.trouble == Some(Trouble::Resend) {
            [0xfc, 0xfc]
        } else {
            [0xfa, 0x01]
        };
        let mut body = tag.to_vec();
        body.extend([0; 10]);
        self.receipts.push_back(wrap(&body, packet[4]));
        Ok(())
    }

    fn answer(&mut self, packet: &[u8]) {
        let mut bench = self.bench.lock();
        let op = u16::from_be_bytes([packet[6], packet[7]]);
        let body = match op {
            0xaa05 => {
                let hung = bench.trouble == Some(Trouble::Hang) && bench.lists > 0;
                let busy = self.state == 3 && (hung || Instant::now() < self.until);
                let mut b = vec![0; 30];
                b[2] = match (busy && self.marking, bench.trouble) {
                    (true, Some(Trouble::Paused)) => 6,
                    (true, _) => 4,
                    _ => self.state,
                };
                b[10] = u8::from(!busy);
                b[11..14].copy_from_slice(&[0, 0x7f, 0xff]);
                let mut inputs = 0xffff_fffdu32;
                if bench.pedal_down {
                    inputs &= !1;
                }
                if bench.door_open {
                    inputs |= 2;
                }
                b[14..18].copy_from_slice(&inputs.to_be_bytes());
                b[18..22].copy_from_slice(&[3, 0, 0, 0]);
                b
            }
            0xaa07 => {
                let moved = bench.trouble == Some(Trouble::HeadMoves) && bench.lists > 0;
                let busy = self.state == 3 && self.z_moving && Instant::now() < self.until;
                let axis_val = bench.axis + i64::from(moved);
                let axis = (0x4000_0000i64 - axis_val) as u32;
                let mut b = vec![0; 42];
                b[14..18].copy_from_slice(&axis.to_be_bytes());
                let flags = if busy {
                    [0xdc, 0, 0x0f, 0]
                } else {
                    [0xcc, 0, 0x0f, 0]
                };
                b[38..42].copy_from_slice(&flags);
                b
            }
            _ => {
                let deaf = bench.trouble == Some(Trouble::IgnoresReset) && self.state == 3;
                if op == 0xaa10 && !deaf {
                    self.state = packet[9];
                    bench.at_rest = self.state == 1;
                    if bench.at_rest {
                        self.until = Instant::now();
                        self.z_moving = false;
                        bench.point(false);
                    }
                }
                vec![0; 10]
            }
        };
        let mut reply = packet[6..8].to_vec();
        reply.extend(body);
        self.commands.push_back(wrap(&reply, packet[4]));
    }
}

impl Transport for SimBoard {
    fn write(&mut self, endpoint: u8, data: &[u8], _timeout: Duration) -> Result<(), Fault> {
        match endpoint {
            DATA_OUT => self.accept_list(data)?,
            COMMAND_OUT => self.answer(data),
            _ => return Err(Fault::Usb("no such endpoint".into())),
        }
        Ok(())
    }

    fn read(&mut self, endpoint: u8, _timeout: Duration) -> Result<Vec<u8>, Fault> {
        let queue = match endpoint {
            DATA_IN => &mut self.receipts,
            COMMAND_IN => &mut self.commands,
            _ => return Err(Fault::Usb("no such endpoint".into())),
        };
        queue.pop_front().ok_or(Fault::Timeout)
    }
}
