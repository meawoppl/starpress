//! Versioned Studio document model, laser operation parameters, material presets,
//! and compiled toolpath preview types shared by backend, art, and frontend.

use crate::{Bounds, Level, Point};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

/// Stable identifier for objects and color rules inside a [`Document`].
pub type ObjId = u64;

/// Top-level workspace workflow mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WorkspaceMode {
    /// Free-placement Figma-on-video Studio mode (direct bed coordinates, SVG/raster/primitives).
    #[default]
    Studio,
    /// Multi-shot AprilTag-tracked footpress workflow for oversized parts.
    Shots,
}

/// RGBA color in sRGB 8-bit channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Default for Rgba {
    fn default() -> Self {
        Self::rgb(246, 239, 230)
    }
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    #[allow(clippy::self_named_constructors)]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        let s = s.trim().strip_prefix('#').unwrap_or(s.trim());
        match s.len() {
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            3 => {
                let r = u8::from_str_radix(&s[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&s[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&s[2..3], 16).ok()? * 17;
                Some(Self::rgb(r, g, b))
            }
            _ => None,
        }
    }

    /// Squared Euclidean RGB distance for matching SVG colors to rules.
    pub fn rgb_dist_sq(self, other: Self) -> u32 {
        let dr = i32::from(self.r) - i32::from(other.r);
        let dg = i32::from(self.g) - i32::from(other.g);
        let db = i32::from(self.b) - i32::from(other.b);
        (dr * dr + dg * dg + db * db) as u32
    }

    pub fn is_visible(self) -> bool {
        self.a > 0
    }
}

/// 2D affine matrix `[a, b, c, d, e, f]`:
/// `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Affine2D(pub [f64; 6]);

impl Default for Affine2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine2D {
    pub const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn apply(self, p: Point) -> Point {
        let [a, b, c, d, e, f] = self.0;
        Point::new(a * p.x + c * p.y + e, b * p.x + d * p.y + f)
    }

    /// Returns `parent * self` (applies `self`, then `parent`).
    pub fn then(self, parent: Self) -> Self {
        let [a1, b1, c1, d1, e1, f1] = self.0;
        let [a2, b2, c2, d2, e2, f2] = parent.0;
        Self([
            a2 * a1 + c2 * b1,
            b2 * a1 + d2 * b1,
            a2 * c1 + c2 * d1,
            b2 * c1 + d2 * d1,
            a2 * e1 + c2 * f1 + e2,
            b2 * e1 + d2 * f1 + f2,
        ])
    }

    pub fn inverse(self) -> Option<Self> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let inv = 1.0 / det;
        Some(Self([
            d * inv,
            -b * inv,
            -c * inv,
            a * inv,
            (c * f - d * e) * inv,
            (b * e - a * f) * inv,
        ]))
    }

    /// SVG `matrix(a b c d e f)` attribute value.
    pub fn svg_matrix(self) -> String {
        let [a, b, c, d, e, f] = self.0;
        format!("matrix({a:.6} {b:.6} {c:.6} {d:.6} {e:.6} {f:.6})")
    }
}

/// Decomposed 2D transform in bed millimetres: `T(tx, ty) * R(rotation) * S(sx, sy)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform2D {
    pub tx: f64,
    pub ty: f64,
    /// Clockwise rotation in radians (y-down bed frame).
    pub rotation: f64,
    pub sx: f64,
    pub sy: f64,
}

impl Default for Transform2D {
    fn default() -> Self {
        Self {
            tx: 0.0,
            ty: 0.0,
            rotation: 0.0,
            sx: 1.0,
            sy: 1.0,
        }
    }
}

impl Transform2D {
    pub fn translate(tx: f64, ty: f64) -> Self {
        Self {
            tx,
            ty,
            ..Self::default()
        }
    }

    pub fn to_affine(self) -> Affine2D {
        let (s, c) = self.rotation.sin_cos();
        Affine2D([
            c * self.sx,
            s * self.sx,
            -s * self.sy,
            c * self.sy,
            self.tx,
            self.ty,
        ])
    }

    /// Rotates around a pivot point in parent space by `delta_rad` clockwise.
    pub fn rotate_around(&mut self, pivot: Point, delta_rad: f64) {
        let (s, c) = delta_rad.sin_cos();
        let dx = self.tx - pivot.x;
        let dy = self.ty - pivot.y;
        self.tx = pivot.x + c * dx - s * dy;
        self.ty = pivot.y + s * dx + c * dy;
        self.rotation += delta_rad;
    }
}

/// Exact vector path command in local object millimetres.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PathCmd {
    MoveTo(Point),
    LineTo(Point),
    QuadTo(Point, Point),
    CubicTo(Point, Point, Point),
    Close,
}

/// A single SVG-like vector subpath/compound path retaining exact Béziers and open/closed state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VectorPath {
    pub cmds: Vec<PathCmd>,
    pub closed: bool,
    pub even_odd: bool,
}

impl VectorPath {
    /// Formats commands as an SVG `d` attribute string.
    pub fn to_svg_d(&self) -> String {
        let mut s = String::with_capacity(self.cmds.len() * 18);
        for cmd in &self.cmds {
            match *cmd {
                PathCmd::MoveTo(p) => {
                    let _ = write!(s, "M{:.3} {:.3}", p.x, p.y);
                }
                PathCmd::LineTo(p) => {
                    let _ = write!(s, "L{:.3} {:.3}", p.x, p.y);
                }
                PathCmd::QuadTo(c, p) => {
                    let _ = write!(s, "Q{:.3} {:.3} {:.3} {:.3}", c.x, c.y, p.x, p.y);
                }
                PathCmd::CubicTo(c1, c2, p) => {
                    let _ = write!(
                        s,
                        "C{:.3} {:.3} {:.3} {:.3} {:.3} {:.3}",
                        c1.x, c1.y, c2.x, c2.y, p.x, p.y
                    );
                }
                PathCmd::Close => s.push('Z'),
            }
        }
        s
    }

    /// Control-point bounding box in local coordinates.
    pub fn control_bounds(&self) -> Option<Bounds> {
        let pts = self.cmds.iter().flat_map(|cmd| match *cmd {
            PathCmd::MoveTo(p) | PathCmd::LineTo(p) => vec![p],
            PathCmd::QuadTo(c, p) => vec![c, p],
            PathCmd::CubicTo(c1, c2, p) => vec![c1, c2, p],
            PathCmd::Close => vec![],
        });
        Bounds::of(pts)
    }
}

/// Built-in parametric shapes creatable directly on the Figma-on-video canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PrimitiveShape {
    Rect {
        width: f64,
        height: f64,
        corner_radius: f64,
    },
    Ellipse {
        width: f64,
        height: f64,
    },
    Line {
        x2: f64,
        y2: f64,
    },
    Polygon {
        sides: u32,
        radius: f64,
    },
    Text {
        text: String,
        font_size_mm: f64,
        letter_spacing: f64,
    },
    QrCode {
        payload: String,
        size_mm: f64,
        invert: bool,
    },
}

impl PrimitiveShape {
    pub fn local_bounds(&self) -> Bounds {
        match *self {
            Self::Rect { width, height, .. } | Self::Ellipse { width, height } => Bounds {
                min: Point::new(0.0, 0.0),
                max: Point::new(width.max(0.1), height.max(0.1)),
            },
            Self::Line { x2, y2 } => Bounds {
                min: Point::new(x2.min(0.0), y2.min(0.0)),
                max: Point::new(x2.max(0.0), y2.max(0.0)),
            },
            Self::Polygon { radius, .. } => {
                let d = (radius * 2.0).max(0.2);
                Bounds {
                    min: Point::new(0.0, 0.0),
                    max: Point::new(d, d),
                }
            }
            Self::Text {
                ref text,
                font_size_mm,
                letter_spacing,
            } => {
                let mut line_count = 0usize;
                let mut longest = 0usize;
                for raw_line in text.split('\n') {
                    line_count += 1;
                    let len = raw_line.chars().filter(|&c| c != '\r').count();
                    longest = longest.max(len);
                }
                let chars = longest.max(1) as f64;
                let lines = line_count.max(1);
                let advance = font_size_mm * 0.65 + letter_spacing;
                let h = font_size_mm.max(0.5);
                let total_h = h * (1.0 + 1.25 * (lines - 1) as f64);
                Bounds {
                    min: Point::new(0.0, 0.0),
                    max: Point::new((chars * advance).max(h), total_h),
                }
            }
            Self::QrCode { size_mm, .. } => {
                let s = size_mm.max(2.0);
                Bounds {
                    min: Point::new(0.0, 0.0),
                    max: Point::new(s, s),
                }
            }
        }
    }
}

/// Content carried by a [`SceneObject`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ObjectKind {
    Group,
    Vector {
        paths: Vec<VectorPath>,
        fill_color: Option<Rgba>,
        stroke_color: Option<Rgba>,
        stroke_width_mm: f64,
        source_layer: Option<String>,
    },
    Primitive(PrimitiveShape),
    Raster {
        asset_id: String,
        width_px: u32,
        height_px: u32,
        width_mm: f64,
        height_mm: f64,
    },
}

/// Hardware laser pen settings with explicit server-validated bounds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LaserPen {
    /// Marking speed in mm/s. Hardware-verified range: 100..=1000; accepted: 20..=2000.
    pub speed_mm_s: f64,
    /// Pulse repetition frequency in kHz (20..=200).
    pub khz: f64,
    /// Q-pulse width in microseconds (1..=(1000/khz - 1)).
    pub q_us: f64,
    /// Number of repeated passes (1..=20).
    pub passes: u8,
    /// Rapid jump speed in mm/s (100..=3000).
    pub jump_mm_s: f64,
    /// Mirror settle delay after jump in microseconds (50..=2000).
    pub jump_delay_us: u32,
    /// Laser shutoff / end-of-stroke delay in microseconds (0..=2000).
    pub mark_end_delay_us: u32,
    /// Delay at polyline corners in microseconds (0..=1000).
    pub corner_delay_us: u32,
    /// Laser-on delay in microseconds (0..=1000).
    pub laser_on_delay_us: u32,
    /// Emit chained MARK records for smooth continuous contours instead of discrete strokes.
    pub continuous_polylines: bool,
}

impl Default for LaserPen {
    fn default() -> Self {
        Self::cf_white()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PenValidation {
    /// Within hardware-tested operating envelope.
    Verified,
    /// Legal controller parameters, but outside the previously tested material/speed envelope.
    Untested(String),
}

impl LaserPen {
    /// Tested on carbon-fibre nylon: bright white mark (600 mm/s, 25 kHz, 20 us).
    pub const fn cf_white() -> Self {
        Self::simple(600.0, 25.0, 20.0)
    }
    /// Tested on carbon-fibre nylon: silver mark (250 mm/s, 20 kHz, 10 us).
    pub const fn cf_silver() -> Self {
        Self::simple(250.0, 20.0, 10.0)
    }
    /// Tested on carbon-fibre nylon: medium grey mark (600 mm/s, 20 kHz, 10 us).
    pub const fn cf_grey() -> Self {
        Self::simple(600.0, 20.0, 10.0)
    }
    /// Tested on carbon-fibre nylon: dark mark (100 mm/s, 20 kHz, 20 us).
    pub const fn cf_dark() -> Self {
        Self::simple(100.0, 20.0, 20.0)
    }

    pub const fn simple(speed_mm_s: f64, khz: f64, q_us: f64) -> Self {
        Self {
            speed_mm_s,
            khz,
            q_us,
            passes: 1,
            jump_mm_s: 1000.0,
            jump_delay_us: 300,
            mark_end_delay_us: 100,
            corner_delay_us: 50,
            laser_on_delay_us: 0,
            continuous_polylines: false,
        }
    }

    /// Validates hard controller limits; returns `Untested` if outside the verified envelope.
    pub fn validate(&self) -> Result<PenValidation, String> {
        if !self.speed_mm_s.is_finite() || !(20.0..=2000.0).contains(&self.speed_mm_s) {
            return Err(format!(
                "speed {:.1} mm/s out of allowed range 20..=2000",
                self.speed_mm_s
            ));
        }
        if !self.khz.is_finite() || !(20.0..=200.0).contains(&self.khz) {
            return Err(format!(
                "frequency {:.1} kHz out of allowed range 20..=200",
                self.khz
            ));
        }
        let max_q = 1000.0 / self.khz - 1.0;
        if !self.q_us.is_finite() || self.q_us < 1.0 || self.q_us > max_q {
            return Err(format!(
                "Q-pulse {:.1} us out of allowed range 1..={:.1} for {:.1} kHz",
                self.q_us, max_q, self.khz
            ));
        }
        if !(1..=20).contains(&self.passes) {
            return Err(format!(
                "passes {} out of allowed range 1..=20",
                self.passes
            ));
        }
        if !self.jump_mm_s.is_finite() || !(100.0..=3000.0).contains(&self.jump_mm_s) {
            return Err(format!(
                "jump speed {:.0} mm/s out of allowed range 100..=3000",
                self.jump_mm_s
            ));
        }
        if !(50..=2000).contains(&self.jump_delay_us) {
            return Err(format!(
                "jump delay {} us out of allowed range 50..=2000",
                self.jump_delay_us
            ));
        }
        if self.mark_end_delay_us > 2000 {
            return Err(format!(
                "mark-end delay {} us exceeds 2000 us",
                self.mark_end_delay_us
            ));
        }
        if self.corner_delay_us > 1000 || self.laser_on_delay_us > 1000 {
            return Err("corner/laser-on delay exceeds 1000 us".into());
        }

        let mut notes = Vec::new();
        if !(100.0..=1000.0).contains(&self.speed_mm_s) {
            notes.push("speed outside tested 100..=1000 mm/s");
        }
        if self.passes > 1 {
            notes.push("multi-pass");
        }
        if self.continuous_polylines {
            notes.push("chained polylines untested on hardware");
        }
        if notes.is_empty() {
            Ok(PenValidation::Verified)
        } else {
            Ok(PenValidation::Untested(notes.join("; ")))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FillParams {
    pub pitch_mm: f64,
    pub angle_deg: f64,
    pub cross_hatch: bool,
    pub cross_angle_deg: f64,
    pub bidirectional: bool,
    pub inset_mm: f64,
    pub outline_pass: bool,
}

impl Default for FillParams {
    fn default() -> Self {
        Self {
            pitch_mm: 0.1,
            angle_deg: 0.0,
            cross_hatch: false,
            cross_angle_deg: 90.0,
            bidirectional: false,
            inset_mm: 0.0,
            outline_pass: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContourParams {
    pub kerf_offset_mm: f64,
    pub closed_only: bool,
    pub inner_first: bool,
}

impl Default for ContourParams {
    fn default() -> Self {
        Self {
            kerf_offset_mm: 0.0,
            closed_only: false,
            inner_first: true,
        }
    }
}

fn default_z_steps() -> u8 {
    1
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CutParams {
    pub kerf_offset_mm: f64,
    pub inner_first: bool,
    pub tab_count: u8,
    pub tab_width_mm: f64,
    pub cooldown_ms: u32,
    /// Downward Z step in mm between Z depth layers (`0.0` disables Z-stepping).
    #[serde(default)]
    pub z_step_mm: f64,
    /// Number of Z depth layers (`1` = surface only; `N` = `N` cuts stepping down by `z_step_mm`
    /// between each, then returning to the work surface on completion).
    #[serde(default = "default_z_steps")]
    pub z_steps: u8,
}

impl Default for CutParams {
    fn default() -> Self {
        Self {
            kerf_offset_mm: 0.05,
            inner_first: true,
            tab_count: 0,
            tab_width_mm: 1.0,
            cooldown_ms: 250,
            z_step_mm: 0.0,
            z_steps: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DitherMode {
    #[default]
    FloydSteinberg,
    Atkinson,
    Bayer4x4,
    Threshold,
    GrayscaleLevels,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RasterParams {
    pub dpi: f64,
    pub dither: DitherMode,
    pub invert: bool,
    /// Brightness adjustment in `-1.0..=1.0`.
    pub brightness: f32,
    /// Contrast adjustment in `-1.0..=1.0`.
    pub contrast: f32,
    pub bidirectional: bool,
    pub overscan_mm: f64,
    pub threshold: u8,
}

impl Default for RasterParams {
    fn default() -> Self {
        Self {
            dpi: 254.0,
            dither: DitherMode::FloydSteinberg,
            invert: false,
            brightness: 0.0,
            contrast: 0.0,
            bidirectional: false,
            overscan_mm: 0.0,
            threshold: 128,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum OpKind {
    Fill(FillParams),
    Contour(ContourParams),
    Cut(CutParams),
    Raster(RasterParams),
    Reference,
}

impl OpKind {
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Fill(_) => "Fill",
            Self::Contour(_) => "Contour",
            Self::Cut(_) => "Cut",
            Self::Raster(_) => "Raster",
            Self::Reference => "Ref",
        }
    }

    pub const fn short_badge(&self) -> &'static str {
        match self {
            Self::Fill(_) => "FILL",
            Self::Contour(_) => "LINE",
            Self::Cut(_) => "CUT",
            Self::Raster(_) => "RAST",
            Self::Reference => "REF",
        }
    }
}

/// Complete operation specification for an object or color rule.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LaserOp {
    pub enabled: bool,
    pub kind: OpKind,
    pub pen: LaserPen,
}

impl Default for LaserOp {
    fn default() -> Self {
        Self {
            enabled: true,
            kind: OpKind::Fill(FillParams::default()),
            pen: LaserPen::cf_white(),
        }
    }
}

impl LaserOp {
    pub fn default_contour() -> Self {
        let mut pen = LaserPen::cf_white();
        pen.continuous_polylines = true;
        Self {
            enabled: true,
            kind: OpKind::Contour(ContourParams::default()),
            pen,
        }
    }

    pub fn default_cut() -> Self {
        let mut pen = LaserPen::simple(120.0, 25.0, 15.0);
        pen.passes = 4;
        pen.continuous_polylines = true;
        Self {
            enabled: true,
            kind: OpKind::Cut(CutParams::default()),
            pen,
        }
    }

    pub fn default_raster() -> Self {
        Self {
            enabled: true,
            kind: OpKind::Raster(RasterParams::default()),
            pen: LaserPen::cf_white(),
        }
    }

    pub fn reference() -> Self {
        Self {
            enabled: false,
            kind: OpKind::Reference,
            pen: LaserPen::cf_white(),
        }
    }
}

/// How an object determines its [`LaserOp`].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "bind")]
pub enum OpBinding {
    /// Inherit from matching [`ColorRule`] (or parent group if no swatch).
    #[default]
    ByColor,
    /// Inherit from parent group's resolved operation.
    InheritParent,
    /// Explicit per-object override.
    Custom(LaserOp),
}

/// Maps an SVG/object color swatch to a shared laser operation and execution priority.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorRule {
    pub id: ObjId,
    pub name: String,
    pub color: Rgba,
    /// Non-color pattern tag (e.g. "A", "B", "CUT") for amber-eyewear legibility.
    pub badge: String,
    /// Lower numbers run first (e.g. Raster 10 -> Fill 20 -> Contour 30 -> Cut 40).
    pub priority: i32,
    pub op: LaserOp,
}

/// Curated material & operation preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialPreset {
    pub id: String,
    pub material: String,
    pub name: String,
    pub verified: bool,
    pub notes: String,
    pub op: LaserOp,
}

impl MaterialPreset {
    pub fn builtins() -> Vec<Self> {
        let mut cut_card = LaserOp::default_cut();
        cut_card.pen.speed_mm_s = 150.0;
        cut_card.pen.khz = 30.0;
        cut_card.pen.q_us = 12.0;
        cut_card.pen.passes = 3;

        let mut score_al = LaserOp::default_contour();
        score_al.pen.speed_mm_s = 400.0;
        score_al.pen.khz = 35.0;
        score_al.pen.q_us = 10.0;

        let fill_al = LaserOp {
            pen: LaserPen::simple(500.0, 35.0, 12.0),
            kind: OpKind::Fill(FillParams {
                pitch_mm: 0.05,
                ..FillParams::default()
            }),
            ..LaserOp::default()
        };

        let mut wood_cut = LaserOp::default_cut();
        wood_cut.pen.speed_mm_s = 80.0;
        wood_cut.pen.khz = 25.0;
        wood_cut.pen.q_us = 18.0;
        wood_cut.pen.passes = 6;

        let mut raster_cf = LaserOp::default_raster();
        raster_cf.pen = LaserPen::cf_white();

        vec![
            Self {
                id: "cf-white".into(),
                material: "CF-Nylon".into(),
                name: "White Mark".into(),
                verified: true,
                notes: "Hardware-tested bright contrast on carbon-fibre nylon (600 mm/s, 25 kHz, 20 us).".into(),
                op: LaserOp {
                    enabled: true,
                    kind: OpKind::Fill(FillParams::default()),
                    pen: LaserPen::cf_white(),
                },
            },
            Self {
                id: "cf-silver".into(),
                material: "CF-Nylon".into(),
                name: "Silver Mark".into(),
                verified: true,
                notes: "Hardware-tested silver tone on carbon-fibre nylon (250 mm/s, 20 kHz, 10 us).".into(),
                op: LaserOp {
                    enabled: true,
                    kind: OpKind::Fill(FillParams::default()),
                    pen: LaserPen::cf_silver(),
                },
            },
            Self {
                id: "cf-grey".into(),
                material: "CF-Nylon".into(),
                name: "Grey Mark".into(),
                verified: true,
                notes: "Hardware-tested mid-grey on carbon-fibre nylon (600 mm/s, 20 kHz, 10 us).".into(),
                op: LaserOp {
                    enabled: true,
                    kind: OpKind::Fill(FillParams::default()),
                    pen: LaserPen::cf_grey(),
                },
            },
            Self {
                id: "cf-dark".into(),
                material: "CF-Nylon".into(),
                name: "Dark Mark".into(),
                verified: true,
                notes: "Hardware-tested dark mark on carbon-fibre nylon (100 mm/s, 20 kHz, 20 us).".into(),
                op: LaserOp {
                    enabled: true,
                    kind: OpKind::Fill(FillParams::default()),
                    pen: LaserPen::cf_dark(),
                },
            },
            Self {
                id: "cf-contour".into(),
                material: "CF-Nylon".into(),
                name: "Fine Contour".into(),
                verified: false,
                notes: "Untested starter contour with chained polylines; test on scrap first.".into(),
                op: LaserOp::default_contour(),
            },
            Self {
                id: "cf-raster".into(),
                material: "CF-Nylon".into(),
                name: "Photo Raster".into(),
                verified: false,
                notes: "Untested 254 DPI Floyd-Steinberg halftone starter using CF White pen.".into(),
                op: raster_cf,
            },
            Self {
                id: "al-fill".into(),
                material: "Anodized Al".into(),
                name: "Fine White Fill".into(),
                verified: false,
                notes: "Untested starter profile for dark anodized aluminum (0.05 mm pitch).".into(),
                op: fill_al,
            },
            Self {
                id: "al-score".into(),
                material: "Anodized Al".into(),
                name: "Crisp Score".into(),
                verified: false,
                notes: "Untested starter contour for anodized aluminum.".into(),
                op: score_al,
            },
            Self {
                id: "card-cut".into(),
                material: "Cardstock".into(),
                name: "Multi-Pass Cut".into(),
                verified: false,
                notes: "Untested multi-pass UV cut; keep extraction on and attend machine.".into(),
                op: cut_card,
            },
            Self {
                id: "wood-cut".into(),
                material: "Thin Wood".into(),
                name: "Deep Cut (High Heat)".into(),
                verified: false,
                notes: "Untested high-heat multi-pass cut; fire risk—stay at machine with extinguisher.".into(),
                op: wood_cut,
            },
        ]
    }
}

/// One node in the hierarchical Studio scene tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneObject {
    pub id: ObjId,
    pub name: String,
    pub parent: Option<ObjId>,
    pub visible: bool,
    pub locked: bool,
    pub order: i32,
    pub transform: Transform2D,
    pub kind: ObjectKind,
    pub op: OpBinding,
    /// Primary swatch color used for [`OpBinding::ByColor`] matching and layer display.
    pub swatch_color: Option<Rgba>,
}

/// The complete single-user Figma-on-video Studio document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub version: u64,
    pub name: String,
    pub objects: Vec<SceneObject>,
    pub color_rules: Vec<ColorRule>,
    pub next_id: ObjId,
}

impl Default for Document {
    fn default() -> Self {
        Self::new("Untitled Workspace")
    }
}

impl Document {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            version: 1,
            name: name.into(),
            objects: Vec::new(),
            color_rules: default_color_rules(),
            next_id: 100,
        }
    }

    pub fn alloc_id(&mut self) -> ObjId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn bump(&mut self) {
        self.version += 1;
    }

    pub fn get(&self, id: ObjId) -> Option<&SceneObject> {
        self.objects.iter().find(|o| o.id == id)
    }

    pub fn get_mut(&mut self, id: ObjId) -> Option<&mut SceneObject> {
        self.objects.iter_mut().find(|o| o.id == id)
    }

    /// Composes parent transforms down to `id` in bed millimetres.
    pub fn world_affine(&self, id: ObjId) -> Affine2D {
        let mut chain = Vec::new();
        let mut cur = Some(id);
        let mut depth = 0;
        while let Some(cid) = cur {
            if depth > 64 {
                break;
            }
            depth += 1;
            if let Some(obj) = self.get(cid) {
                chain.push(obj.transform.to_affine());
                cur = obj.parent;
            } else {
                break;
            }
        }
        let mut acc = Affine2D::IDENTITY;
        for local in chain {
            acc = acc.then(local);
        }
        acc
    }

    /// True if `id` and all of its ancestor groups are visible.
    pub fn effective_visible(&self, id: ObjId) -> bool {
        let mut cur = Some(id);
        let mut depth = 0;
        while let Some(cid) = cur {
            if depth > 64 {
                break;
            }
            depth += 1;
            let Some(obj) = self.get(cid) else {
                return false;
            };
            if !obj.visible {
                return false;
            }
            cur = obj.parent;
        }
        true
    }

    /// True if `id` or any ancestor group is locked.
    pub fn effective_locked(&self, id: ObjId) -> bool {
        let mut cur = Some(id);
        let mut depth = 0;
        while let Some(cid) = cur {
            if depth > 64 {
                break;
            }
            depth += 1;
            let Some(obj) = self.get(cid) else {
                return false;
            };
            if obj.locked {
                return true;
            }
            cur = obj.parent;
        }
        false
    }

    /// Finds the closest matching color rule (within squared RGB threshold `<= 48*48`).
    pub fn match_color_rule(&self, color: Rgba) -> Option<&ColorRule> {
        const MAX_DIST_SQ: u32 = 48 * 48 * 3;
        self.color_rules
            .iter()
            .filter_map(|r| {
                let d = r.color.rgb_dist_sq(color);
                (d <= MAX_DIST_SQ).then_some((d, r))
            })
            .min_by_key(|(d, _)| *d)
            .map(|(_, r)| r)
    }

    /// Resolves the effective `(priority, LaserOp)` for an object.
    pub fn resolve_op(&self, id: ObjId) -> Option<(i32, LaserOp)> {
        let mut cur = Some(id);
        let mut depth = 0;
        while let Some(cid) = cur {
            if depth > 64 {
                break;
            }
            depth += 1;
            let obj = self.get(cid)?;
            match obj.op {
                OpBinding::Custom(op) => {
                    let prio = default_priority_for(&op.kind);
                    return Some((prio, op));
                }
                OpBinding::ByColor => {
                    if let Some(swatch) = obj.swatch_color {
                        if let Some(rule) = self.match_color_rule(swatch) {
                            return Some((rule.priority, rule.op));
                        }
                    }
                    // Raster objects default to Raster op if no color rule matches.
                    if matches!(obj.kind, ObjectKind::Raster { .. }) {
                        return Some((10, LaserOp::default_raster()));
                    }
                    // Open-stroke-only vectors default to Contour.
                    if let ObjectKind::Vector {
                        fill_color: None,
                        stroke_color: Some(_),
                        ..
                    } = &obj.kind
                    {
                        return Some((30, LaserOp::default_contour()));
                    }
                    if let Some(parent) = obj.parent {
                        cur = Some(parent);
                    } else {
                        return Some((20, LaserOp::default()));
                    }
                }
                OpBinding::InheritParent => {
                    if let Some(parent) = obj.parent {
                        cur = Some(parent);
                    } else {
                        return Some((20, LaserOp::default()));
                    }
                }
            }
        }
        None
    }

    /// Local bounding box of a single non-group object in its own local mm frame.
    pub fn local_bounds(kind: &ObjectKind) -> Option<Bounds> {
        match kind {
            ObjectKind::Group => None,
            ObjectKind::Vector { paths, .. } => {
                let mut pts = Vec::new();
                for p in paths {
                    if let Some(b) = p.control_bounds() {
                        pts.push(b.min);
                        pts.push(b.max);
                    }
                }
                Bounds::of(pts)
            }
            ObjectKind::Primitive(shape) => Some(shape.local_bounds()),
            ObjectKind::Raster {
                width_mm,
                height_mm,
                ..
            } => Some(Bounds {
                min: Point::new(0.0, 0.0),
                max: Point::new(width_mm.max(0.1), height_mm.max(0.1)),
            }),
        }
    }

    /// World bounding box in bed millimetres (handles groups recursively).
    pub fn world_bounds(&self, id: ObjId) -> Option<Bounds> {
        let obj = self.get(id)?;
        match &obj.kind {
            ObjectKind::Group => {
                let mut pts = Vec::new();
                for child in self.objects.iter().filter(|o| o.parent == Some(id)) {
                    if let Some(b) = self.world_bounds(child.id) {
                        pts.push(b.min);
                        pts.push(b.max);
                    }
                }
                Bounds::of(pts)
            }
            _ => {
                let local = Self::local_bounds(&obj.kind)?;
                let xf = self.world_affine(id);
                Bounds::of(local.corners().map(|c| xf.apply(c)))
            }
        }
    }
}

pub const fn default_priority_for(kind: &OpKind) -> i32 {
    match kind {
        OpKind::Raster(_) => 10,
        OpKind::Fill(_) => 20,
        OpKind::Contour(_) => 30,
        OpKind::Cut(_) => 40,
        OpKind::Reference => 99,
    }
}

pub fn default_color_rules() -> Vec<ColorRule> {
    vec![
        ColorRule {
            id: 1,
            name: "Black · Fill".into(),
            color: Rgba::rgb(0, 0, 0),
            badge: "F1".into(),
            priority: 20,
            op: LaserOp {
                enabled: true,
                kind: OpKind::Fill(FillParams::default()),
                pen: LaserPen::cf_white(),
            },
        },
        ColorRule {
            id: 2,
            name: "White · Fill".into(),
            color: Rgba::rgb(255, 255, 255),
            badge: "F2".into(),
            priority: 21,
            op: LaserOp {
                enabled: true,
                kind: OpKind::Fill(FillParams::default()),
                pen: LaserPen::cf_white(),
            },
        },
        ColorRule {
            id: 3,
            name: "Green · Score".into(),
            color: Rgba::rgb(0, 180, 70),
            badge: "LN".into(),
            priority: 30,
            op: LaserOp::default_contour(),
        },
        ColorRule {
            id: 4,
            name: "Red · Cut".into(),
            color: Rgba::rgb(220, 40, 30),
            badge: "CUT".into(),
            priority: 40,
            op: LaserOp::default_cut(),
        },
        ColorRule {
            id: 5,
            name: "Amber · Silver Fill".into(),
            color: Rgba::rgb(245, 165, 35),
            badge: "AG".into(),
            priority: 22,
            op: LaserOp {
                enabled: true,
                kind: OpKind::Fill(FillParams::default()),
                pen: LaserPen::cf_silver(),
            },
        },
        ColorRule {
            id: 6,
            name: "Magenta · Ref Only".into(),
            color: Rgba::rgb(200, 40, 180),
            badge: "REF".into(),
            priority: 99,
            op: LaserOp::reference(),
        },
    ]
}

/// Thermal / fire risk classification surfaced prominently before arming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThermalRisk {
    #[default]
    Low,
    Elevated,
    HighCut,
}

/// One straight mark segment in bed millimetres for preview visualization.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PreviewStroke {
    pub from: Point,
    pub to: Point,
}

/// One continuous polyline in bed millimetres for preview visualization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewPolyline {
    pub points: Vec<Point>,
    pub closed: bool,
}

/// One compiled execution pass in order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewPass {
    pub label: String,
    pub op_badge: String,
    pub color: Rgba,
    pub passes: u8,
    pub strokes: Vec<PreviewStroke>,
    pub polylines: Vec<PreviewPolyline>,
    pub seconds: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioDiagnostic {
    pub level: Level,
    pub obj_id: Option<ObjId>,
    pub message: String,
}

/// Compiled toolpath summary & geometry sent to the browser for live overlay and preflight checks.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolpathPreview {
    pub doc_version: u64,
    pub passes: Vec<PreviewPass>,
    pub jumps: Vec<(Point, Point)>,
    pub total_seconds: f64,
    pub total_strokes: usize,
    pub total_polylines: usize,
    pub bounds: Option<Bounds>,
    pub out_of_field: Vec<ObjId>,
    pub thermal_risk: ThermalRisk,
    pub diagnostics: Vec<StudioDiagnostic>,
    pub valid_to_arm: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn affine_composition_and_inverse_round_trip() {
        let parent = Transform2D {
            tx: 10.0,
            ty: -5.0,
            rotation: 0.4,
            sx: 1.5,
            sy: 0.8,
        }
        .to_affine();
        let child = Transform2D {
            tx: 3.0,
            ty: 4.0,
            rotation: -0.25,
            sx: 2.0,
            sy: 2.0,
        }
        .to_affine();
        let world = child.then(parent);
        let inv = world.inverse().unwrap();
        let p = Point::new(7.2, -3.1);
        let back = inv.apply(world.apply(p));
        assert!(p.distance(back) < 1e-9);
    }

    #[test]
    fn document_resolves_color_and_parent_rules() {
        let mut doc = Document::new("Test");
        let gid = doc.alloc_id();
        let rid = doc.alloc_id();
        doc.objects.push(SceneObject {
            id: gid,
            name: "Group".into(),
            parent: None,
            visible: true,
            locked: false,
            order: 0,
            transform: Transform2D::translate(5.0, 5.0),
            kind: ObjectKind::Group,
            op: OpBinding::Custom(LaserOp::default_contour()),
            swatch_color: None,
        });
        doc.objects.push(SceneObject {
            id: rid,
            name: "Red Cut".into(),
            parent: Some(gid),
            visible: true,
            locked: false,
            order: 1,
            transform: Transform2D::translate(2.0, 3.0),
            kind: ObjectKind::Primitive(PrimitiveShape::Rect {
                width: 10.0,
                height: 6.0,
                corner_radius: 0.0,
            }),
            op: OpBinding::ByColor,
            swatch_color: Some(Rgba::rgb(225, 35, 25)),
        });

        let (prio, op) = doc.resolve_op(rid).unwrap();
        assert_eq!(prio, 40);
        assert!(matches!(op.kind, OpKind::Cut(_)));
        let b = doc.world_bounds(rid).unwrap();
        assert!((b.min.x - 7.0).abs() < 1e-9);
        assert!((b.max.y - 14.0).abs() < 1e-9);
    }

    #[test]
    fn pen_validation_enforces_hardware_envelope() {
        assert_eq!(LaserPen::cf_white().validate(), Ok(PenValidation::Verified));
        let mut bad = LaserPen::cf_white();
        bad.khz = 10.0;
        assert!(bad.validate().is_err());
        let mut fast = LaserPen::cf_white();
        fast.speed_mm_s = 1500.0;
        assert!(matches!(fast.validate(), Ok(PenValidation::Untested(_))));
    }

    #[test]
    fn document_serde_round_trip() {
        let mut doc = Document::new("RoundTrip");
        let id = doc.alloc_id();
        doc.objects.push(SceneObject {
            id,
            name: "Path".into(),
            parent: None,
            visible: true,
            locked: false,
            order: 0,
            transform: Transform2D::default(),
            kind: ObjectKind::Vector {
                paths: vec![VectorPath {
                    cmds: vec![
                        PathCmd::MoveTo(Point::new(0.0, 0.0)),
                        PathCmd::CubicTo(
                            Point::new(1.0, 0.0),
                            Point::new(2.0, 1.0),
                            Point::new(2.0, 2.0),
                        ),
                        PathCmd::Close,
                    ],
                    closed: true,
                    even_odd: false,
                }],
                fill_color: Some(Rgba::rgb(0, 0, 0)),
                stroke_color: None,
                stroke_width_mm: 0.0,
                source_layer: Some("layer1".into()),
            },
            op: OpBinding::ByColor,
            swatch_color: Some(Rgba::rgb(0, 0, 0)),
        });
        let json = serde_json::to_string(&doc).unwrap();
        let back: Document = serde_json::from_str(&json).unwrap();
        assert_eq!(back, doc);
    }

    #[test]
    fn cut_params_z_stepping_serde_defaults_and_round_trips() {
        let legacy = r#"{"kerf_offset_mm":0.05,"inner_first":true,"tab_count":0,"tab_width_mm":1.0,"cooldown_ms":250}"#;
        let parsed: CutParams = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.z_step_mm, 0.0);
        assert_eq!(parsed.z_steps, 1);

        let stepped = CutParams {
            z_step_mm: 0.25,
            z_steps: 5,
            ..Default::default()
        };
        let encoded = serde_json::to_string(&stepped).unwrap();
        assert_eq!(
            serde_json::from_str::<CutParams>(&encoded).unwrap(),
            stepped
        );
    }
}
