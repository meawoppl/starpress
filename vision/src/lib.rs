//! Camera registration for a single work plane. Picture coordinates start at
//! the upper left image edge, so the first sample centre is (0.5, 0.5).
mod calibration;
mod detection;
mod dots;
mod motion;
mod tracking;
pub use calibration::Calibration;
pub use detection::{detect, detect_inverted};
pub use dots::{find_blobs, find_dots, find_dots_with, find_red_dot, grid};
pub use motion::{Activity, Cells, Motion};
pub use tracking::{extend, learn, track, Fit};

use shared::Point;
fn finite(p: Point) -> bool {
    p.x.is_finite() && p.y.is_finite()
}
#[derive(Clone, Copy)]
struct Frame<'a> {
    data: &'a [u8],
    w: usize,
    h: usize,
    stride: usize,
}
impl<'a> Frame<'a> {
    fn new(data: &'a [u8], w: usize, h: usize, stride: usize) -> Option<Self> {
        if !(16..=16384).contains(&w)
            || !(16..=16384).contains(&h)
            || stride < w
            || w * h > 32_000_000
            || data.len() < (h - 1).checked_mul(stride)?.checked_add(w)?
        {
            return None;
        }
        Some(Self { data, w, h, stride })
    }
    fn get(self, x: usize, y: usize) -> u8 {
        self.data[y * self.stride + x]
    }
    fn sample(self, p: Point) -> Option<f64> {
        let (x, y) = (p.x - 0.5, p.y - 0.5);
        if !(0.0..(self.w - 1) as f64).contains(&x) || !(0.0..(self.h - 1) as f64).contains(&y) {
            return None;
        }
        let (i, j) = (x as usize, y as usize);
        let (a, b) = (x.fract(), y.fract());
        let row = |k| (1. - a) * self.get(i, k) as f64 + a * self.get(i + 1, k) as f64;
        Some((1. - b) * row(j) + b * row(j + 1))
    }
}
