//! Which way up a photo is. Cameras store the pixels as the sensor has them, with a note on
//! how to turn them.

use shared::Transform2D;
use std::f64::consts::{FRAC_PI_2, PI};

const ORIENTATION: u16 = 0x0112;
const SHORT: u16 = 3;

/// The numbers of the TIFF block that the note is in.
struct Tiff<'a> {
    bytes: &'a [u8],
    big_endian: bool,
}

impl Tiff<'_> {
    fn short(&self, at: usize) -> Option<u16> {
        let b = self.bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }

    fn long(&self, at: usize) -> Option<usize> {
        let b = self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        } as usize)
    }

    /// Where the orientation is, and what it says.
    fn orientation(&self) -> Option<(usize, u16)> {
        let first = self.long(4)?;
        let entries = usize::from(self.short(first)?);
        (0..entries).find_map(|i| {
            let at = first + 2 + 12 * i;
            let ours = self.short(at)? == ORIENTATION
                && self.short(at + 2)? == SHORT
                && self.long(at + 4)? == 1;
            ours.then(|| Some((at + 8, self.short(at + 8)?))).flatten()
        })
    }
}

/// Finds the note in a JPEG: the position of its two bytes, and the number in them.
fn find(jpeg: &[u8]) -> Option<(usize, u16, bool)> {
    if !jpeg.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    loop {
        let &[0xff, marker, high, low] = jpeg.get(at..at + 4)? else {
            return None;
        };
        // The picture itself begins, and notes come before it.
        if marker == 0xda {
            return None;
        }
        let end = at + 2 + usize::from(u16::from_be_bytes([high, low]));
        let body = jpeg.get(at + 4..end)?;
        if let (0xe1, Some(bytes)) = (marker, body.strip_prefix(b"Exif\0\0")) {
            let big_endian = match bytes.get(..4)? {
                b"MM\0\x2a" => true,
                b"II\x2a\0" => false,
                _ => return None,
            };
            let (offset, number) = Tiff { bytes, big_endian }.orientation()?;
            return Some((at + 10 + offset, number, big_endian));
        }
        at = end;
    }
}

/// Reads how to turn a photo so that it is upright, and takes the note out of it. Otherwise
/// browsers would turn it once more.
pub fn take_orientation(jpeg: &mut [u8]) -> Transform2D {
    let Some((at, number, big_endian)) = find(jpeg) else {
        return Transform2D::default();
    };
    let upright: [u8; 2] = if big_endian { [0, 1] } else { [1, 0] };
    jpeg[at..at + 2].copy_from_slice(&upright);
    let (rotation, sx) = match number {
        2 => (0.0, -1.0),
        3 => (PI, 1.0),
        4 => (PI, -1.0),
        5 => (-FRAC_PI_2, -1.0),
        6 => (FRAC_PI_2, 1.0),
        7 => (FRAC_PI_2, -1.0),
        8 => (-FRAC_PI_2, 1.0),
        _ => (0.0, 1.0),
    };
    Transform2D {
        rotation,
        sx,
        ..Transform2D::default()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use shared::Point;

    /// A JPEG of 3 × 2 pixels up to where its data would begin, with this note.
    pub fn photo(orientation: u16, big_endian: bool) -> Vec<u8> {
        let short = |v: u16| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let long = |v: u32| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let mut tiff = if big_endian {
            *b"MM\0\x2a"
        } else {
            *b"II\x2a\0"
        }
        .to_vec();
        tiff.extend(long(8));
        tiff.extend(short(2));
        for (tag, value) in [(0x0100, 3), (ORIENTATION, orientation)] {
            tiff.extend(short(tag));
            tiff.extend(short(SHORT));
            tiff.extend(long(1));
            tiff.extend(short(value));
            tiff.extend([0, 0]);
        }
        tiff.extend(long(0));
        let mut out = b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0\xff\xe1".to_vec();
        out.extend((8 + tiff.len() as u16).to_be_bytes());
        out.extend(b"Exif\0\0");
        out.extend(tiff);
        out.extend(b"\xff\xc0\0\x0b\x08\0\x02\0\x03\x01\x01\x11\0");
        out.extend(b"\xff\xda\0\x08\x01\x01\0\0\x3f\0\0\xff\xd9");
        out
    }

    #[test]
    fn every_orientation_ends_up_upright() {
        // Where the first pixel, the one to its right and the one below it belong.
        type At = (f64, f64);
        let wanted: [(u16, At, At); 8] = [
            (1, (1.0, 0.0), (0.0, 1.0)),
            (2, (-1.0, 0.0), (0.0, 1.0)),
            (3, (-1.0, 0.0), (0.0, -1.0)),
            (4, (1.0, 0.0), (0.0, -1.0)),
            (5, (0.0, 1.0), (1.0, 0.0)),
            (6, (0.0, 1.0), (-1.0, 0.0)),
            (7, (0.0, -1.0), (-1.0, 0.0)),
            (8, (0.0, -1.0), (1.0, 0.0)),
        ];
        for (number, right, below) in wanted {
            for big_endian in [false, true] {
                let mut jpeg = photo(number, big_endian);
                let turn = take_orientation(&mut jpeg).to_affine();
                let goes = |x, y, (u, v): At| {
                    let p = turn.apply(Point::new(x, y));
                    assert!(p.distance(Point::new(u, v)) < 1e-9, "{number}: {p:?}");
                };
                goes(1.0, 0.0, right);
                goes(0.0, 1.0, below);
                assert_eq!(jpeg, photo(1, big_endian));
            }
        }
    }

    #[test]
    fn damaged_notes_are_ignored() {
        let whole = photo(6, false);
        for length in 0..whole.len() {
            take_orientation(&mut whole[..length].to_vec());
        }
        for at in 0..whole.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut broken = whole.clone();
                broken[at] = value;
                take_orientation(&mut broken);
            }
        }
        for odd in [0, 9, 700] {
            let turn = take_orientation(&mut photo(odd, true));
            assert_eq!(turn, Transform2D::default());
        }
    }
}
