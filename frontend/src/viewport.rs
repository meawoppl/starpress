//! Pan & zoom metric viewport math for the Figma-on-video Studio canvas.
//!
//! Bed coordinates are in millimetres (`+x` right, `+y` down, `(0, 0)` at laser field centre).

use shared::{Bounds, Point, FIELD_HALF_MM};

pub const MIN_PX_PER_MM: f64 = 2.0;
pub const MAX_PX_PER_MM: f64 = 90.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Bed mm coordinate currently at the centre of the viewport.
    pub cx: f64,
    pub cy: f64,
    /// Zoom scale in CSS pixels per bed millimetre.
    pub px_per_mm: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            cx: 0.0,
            cy: 0.0,
            px_per_mm: 8.5,
        }
    }
}

impl Viewport {
    pub fn fit_field(view_w: f64, view_h: f64) -> Self {
        let span = FIELD_HALF_MM * 2.0 + 18.0;
        let bounds = Bounds {
            min: Point::new(-span / 2.0, -span / 2.0),
            max: Point::new(span / 2.0, span / 2.0),
        };
        Self::fit_bounds(bounds, view_w, view_h, 48.0)
    }

    pub fn fit_bounds(bounds: Bounds, view_w: f64, view_h: f64, pad_px: f64) -> Self {
        let avail_w = (view_w - pad_px * 2.0).max(80.0);
        let avail_h = (view_h - pad_px * 2.0).max(80.0);
        let bw = bounds.width().max(5.0);
        let bh = bounds.height().max(5.0);
        let px_per_mm = (avail_w / bw)
            .min(avail_h / bh)
            .clamp(MIN_PX_PER_MM, MAX_PX_PER_MM);
        let c = bounds.centre();
        Self {
            cx: c.x,
            cy: c.y,
            px_per_mm,
        }
    }

    pub fn bed_to_screen(self, bed: Point, view_w: f64, view_h: f64) -> Point {
        Point::new(
            view_w * 0.5 + (bed.x - self.cx) * self.px_per_mm,
            view_h * 0.5 + (bed.y - self.cy) * self.px_per_mm,
        )
    }

    pub fn screen_to_bed(self, screen: Point, view_w: f64, view_h: f64) -> Point {
        Point::new(
            self.cx + (screen.x - view_w * 0.5) / self.px_per_mm,
            self.cy + (screen.y - view_h * 0.5) / self.px_per_mm,
        )
    }

    /// Zooms smoothly keeping `screen_pt` fixed over the same physical bed coordinate.
    pub fn zoom_at(&mut self, screen_pt: Point, factor: f64, view_w: f64, view_h: f64) {
        let before = self.screen_to_bed(screen_pt, view_w, view_h);
        self.px_per_mm = (self.px_per_mm * factor).clamp(MIN_PX_PER_MM, MAX_PX_PER_MM);
        let after = self.screen_to_bed(screen_pt, view_w, view_h);
        self.cx += before.x - after.x;
        self.cy += before.y - after.y;
    }

    pub fn pan_by_screen(&mut self, dx_px: f64, dy_px: f64) {
        self.cx -= dx_px / self.px_per_mm;
        self.cy -= dy_px / self.px_per_mm;
    }

    /// Visible bed-mm SVG viewBox `(min_x, min_y, width, height)`.
    pub fn view_box(self, view_w: f64, view_h: f64) -> (f64, f64, f64, f64) {
        let w_mm = view_w.max(1.0) / self.px_per_mm;
        let h_mm = view_h.max(1.0) / self.px_per_mm;
        (self.cx - w_mm * 0.5, self.cy - h_mm * 0.5, w_mm, h_mm)
    }

    /// Chooses a clean ruler major-tick interval in mm based on current zoom.
    pub fn ruler_step_mm(self) -> f64 {
        let target_mm = 70.0 / self.px_per_mm;
        for step in [0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0] {
            if step >= target_mm {
                return step;
            }
        }
        50.0
    }

    /// Approximate display zoom percentage relative to ~3.78 px/mm (96 DPI 1:1).
    pub fn zoom_percent(self) -> u32 {
        (self.px_per_mm / 3.7795 * 100.0).round().max(1.0) as u32
    }
}

pub fn snap_value(v: f64, step: f64) -> f64 {
    if step <= 0.0 {
        return v;
    }
    (v / step).round() * step
}
