//! Framing, commands and status of the controller.

use crate::{require, Fault};
use serde::Serialize;
use std::time::Duration;

pub const DATA_OUT: u8 = 0x02;
pub const DATA_IN: u8 = 0x84;
pub const COMMAND_OUT: u8 = 0x06;
pub const COMMAND_IN: u8 = 0x88;

const PEDAL: u32 = 1;
const DOOR: u32 = 2;
/// Door closed and pedal up.
const RESTING: u32 = 0xffff_fffd;

/// Whole USB packets in either direction. A read that finds nothing is [`Fault::Timeout`].
pub trait Transport: Send {
    fn write(&mut self, endpoint: u8, data: &[u8], timeout: Duration) -> Result<(), Fault>;
    fn read(&mut self, endpoint: u8, timeout: Duration) -> Result<Vec<u8>, Fault>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Inputs(pub u32);

impl Inputs {
    pub fn pedal_down(self) -> bool {
        self.0 & PEDAL == 0
    }
    pub fn door_open(self) -> bool {
        self.0 & DOOR != 0
    }
    /// Nothing changed from rest, optionally whatever the door reads.
    pub fn resting(self, ignore_door: bool) -> bool {
        let v = if ignore_door { self.0 & !DOOR } else { self.0 };
        v == if ignore_door {
            RESTING & !DOOR
        } else {
            RESTING
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Status {
    pub state: u8,
    /// Zero while the scanner is busy.
    pub idle: u8,
    pub inputs: Inputs,
    pub outputs: u32,
    pub device_flags: u16,
    pub axis_flags: u32,
    /// Head height in motor counts.
    pub axis: i64,
    pub cache: u32,
}

pub fn checksum(b: &[u8]) -> u8 {
    let n = b.len();
    b[6].wrapping_add(b[7])
        .wrapping_add(b[n - 4])
        .wrapping_add(b[n - 3])
}

pub fn wrap(payload: &[u8], seq: u8) -> Vec<u8> {
    let mut b = vec![0xfe, 0xff];
    b.extend((8 + payload.len() as u16).to_be_bytes());
    b.extend([seq, 0]);
    b.extend_from_slice(payload);
    b.extend([0, 0]);
    let n = b.len();
    b[n - 1] = checksum(&b);
    b
}

fn check_frame(r: &[u8]) -> Result<(), Fault> {
    require(
        r.len() >= 20
            && r[..2] == [0xfe, 0xff]
            && usize::from(u16::from_be_bytes([r[2], r[3]])) == r.len()
            && checksum(r) == r[r.len() - 1],
        "invalid USB frame or checksum",
    )?;
    let error = (r[5] >> 1) & 7;
    require(error == 0, format!("controller transport error {error}"))
}

fn check_receipt(r: &[u8], seq: u8) -> Result<(), Fault> {
    check_frame(r)?;
    let tag = [r[6], r[7]];
    require(
        tag != [0xfc, 0xfc] && tag != [0xfa, 0x03],
        "controller asked for a resend, not repeated",
    )?;
    let known = match tag {
        [0xfb, 0xfb] => r[6..18] == [0xfb; 12],
        [0xfa, 0xfa] => r[6..18] == [0xfa; 12],
        [0xfa, 0x01 | 0x02] => r[8..18] == [0; 10],
        _ => false,
    };
    require(
        r.len() == 20 && r[4] == seq && r[5] <= 1 && known,
        "unrecognised data receipt",
    )
}

pub struct Link {
    usb: Box<dyn Transport>,
    seq: u8,
}

impl Link {
    /// Takes over the board, discarding replies a previous program left unread.
    pub fn new(mut usb: Box<dyn Transport>) -> Result<Self, Fault> {
        for _ in 0..16 {
            match usb.read(COMMAND_IN, Duration::from_millis(50)) {
                Ok(_) => {}
                Err(Fault::Timeout) => return Ok(Self { usb, seq: 0 }),
                Err(e) => return Err(e),
            }
        }
        Err(Fault::Check("controller keeps talking unprompted".into()))
    }

    /// Sends a 12 byte command payload and returns the reply after its operation code.
    pub(crate) fn command(&mut self, payload: [u8; 12], wait: Duration) -> Result<Vec<u8>, Fault> {
        self.seq = self.seq % 15 + 1;
        let seq = 128 + self.seq;
        self.usb.write(
            COMMAND_OUT,
            &wrap(&payload, seq),
            Duration::from_millis(100),
        )?;
        let r = self.usb.read(COMMAND_IN, wait)?;
        check_frame(&r)?;
        require(
            r[4] == seq && r[6..8] == payload[..2] && r[8] == 0,
            "unexpected acknowledgement",
        )?;
        Ok(r[8..r.len() - 2].to_vec())
    }

    fn simple(&mut self, op: u16, param: u16) -> Result<Vec<u8>, Fault> {
        let mut p = [0; 12];
        p[..2].copy_from_slice(&op.to_be_bytes());
        p[2..4].copy_from_slice(&param.to_be_bytes());
        self.command(p, Duration::from_millis(100))
    }

    /// Stops everything and switches the laser off.
    pub fn reset(&mut self) -> Result<(), Fault> {
        self.simple(0xaa10, 1).map(drop)
    }
    pub(crate) fn start(&mut self) -> Result<(), Fault> {
        self.simple(0xaa10, 3).map(drop)
    }
    pub(crate) fn clear(&mut self) -> Result<(), Fault> {
        self.simple(0xaa18, 0).map(drop)
    }

    pub fn status(&mut self) -> Result<Status, Fault> {
        let s = self.simple(0xaa05, 0)?;
        let a = self.simple(0xaa07, 0)?;
        require(s.len() == 30 && a.len() == 42, "unexpected status length")?;
        let word = |b: &[u8]| b.iter().fold(0u32, |v, &x| v << 8 | u32::from(x));
        Ok(Status {
            state: s[2],
            idle: s[10],
            inputs: Inputs(word(&s[14..18])),
            outputs: word(&s[18..22]),
            device_flags: word(&s[3..5]) as u16,
            axis_flags: word(&a[38..42]),
            axis: 0x4000_0000 - i64::from(word(&a[14..18])),
            cache: word(&s[11..14]),
        })
    }

    /// An old receipt must never pass for a new one.
    pub(crate) fn require_no_receipt(&mut self) -> Result<(), Fault> {
        match self.usb.read(DATA_IN, Duration::from_millis(25)) {
            Err(Fault::Timeout) => Ok(()),
            Ok(_) => Err(Fault::Check("old data receipt still waiting".into())),
            Err(e) => Err(e),
        }
    }

    /// Sends one list, once.
    pub(crate) fn submit(&mut self, body: &[u8], seq: u8) -> Result<(), Fault> {
        self.usb
            .write(DATA_OUT, &wrap(body, seq), Duration::from_millis(80))?;
        let r = self.usb.read(DATA_IN, Duration::from_millis(100))?;
        check_receipt(&r, seq)
    }
}
