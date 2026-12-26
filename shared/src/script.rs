//! Scriptable marking API types: live frame & alignment context, parametric starfield
//! generation, arbitrary SVG/object staging, and next-pedal-push preview summaries.

use crate::{
    Affine2D, BedOrientation, Bounds, CameraMap, ColorRule, LaserOp, Machine, ObjId, Phase, Pose,
    SceneObject, StudioDiagnostic, TagSeen, ThermalRisk, ToolpathPreview, Transform2D,
    WorkspaceMode,
};
use serde::{Deserialize, Serialize};

pub const SCRIPT_CONTEXT_PATH: &str = "/api/script/context";
pub const SCRIPT_FRAME_PATH: &str = "/api/script/frame.jpg";
pub const SCRIPT_MARK_PATH: &str = "/api/script/mark";
pub const SCRIPT_STAGE_PATH: &str = "/api/script/stage";
pub const SCRIPT_PREVIEW_PATH: &str = "/preview";
pub const SCRIPT_API_PREVIEW_PATH: &str = "/api/script/preview";
pub const SCRIPT_PREVIEW_SVG_PATH: &str = "/api/script/preview.svg";
pub const SCRIPT_ARM_PATH: &str = "/api/script/arm";
pub const SCRIPT_DISARM_PATH: &str = "/api/script/disarm";

fn default_one() -> f64 {
    1.0
}

fn default_true() -> bool {
    true
}

fn default_star_width_mm() -> f64 {
    56.0
}

fn default_star_height_mm() -> f64 {
    56.0
}

fn default_seed() -> u64 {
    1
}

fn default_star_count() -> usize {
    36
}

fn default_dot_count() -> usize {
    48
}

fn default_min_star_mm() -> f64 {
    0.9
}

fn default_max_star_mm() -> f64 {
    2.6
}

fn default_min_dot_mm() -> f64 {
    0.25
}

fn default_max_dot_mm() -> f64 {
    0.65
}

fn default_inner_ratio() -> f64 {
    0.26
}

fn default_margin_mm() -> f64 {
    1.5
}

fn default_min_gap_mm() -> f64 {
    0.8
}

/// Optional workplace / workpiece alignment transforming script-local millimetres into bed
/// millimetres (`±34.5 mm`, `+x` right, `+y` down in the active [`BedOrientation`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptAlignment {
    /// Translation in bed millimetres.
    #[serde(default)]
    pub tx_mm: f64,
    #[serde(default)]
    pub ty_mm: f64,
    /// Clockwise rotation in degrees.
    #[serde(default)]
    pub rotation_deg: f64,
    /// Optional non-uniform scale (defaults to `1.0`).
    #[serde(default = "default_one")]
    pub scale_x: f64,
    #[serde(default = "default_one")]
    pub scale_y: f64,
    /// Optional raw 2D affine matrix `[a, b, c, d, e, f]` overriding `tx/ty/rotation/scale`.
    #[serde(default)]
    pub matrix: Option<[f64; 6]>,
    /// When `true`, compose on top of the live AprilTag workpiece-to-bed pose if tracked.
    #[serde(default)]
    pub use_workpiece_pose: bool,
    /// Human-readable label shown on the live preview overlay.
    #[serde(default)]
    pub label: Option<String>,
}

impl Default for ScriptAlignment {
    fn default() -> Self {
        Self {
            tx_mm: 0.0,
            ty_mm: 0.0,
            rotation_deg: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            matrix: None,
            use_workpiece_pose: false,
            label: None,
        }
    }
}

impl ScriptAlignment {
    /// Resolves this alignment into a bed-space [`Affine2D`], validating finite numbers and
    /// optionally composing onto a tracked `workpiece_to_bed` transform.
    pub fn resolve(&self, workpiece_to_bed: Option<Affine2D>) -> Result<Affine2D, String> {
        let local = if let Some(m) = self.matrix {
            if !m.iter().all(|v| v.is_finite()) {
                return Err("Alignment matrix contains non-finite numbers.".into());
            }
            Affine2D(m)
        } else {
            if !self.tx_mm.is_finite()
                || !self.ty_mm.is_finite()
                || !self.rotation_deg.is_finite()
                || !self.scale_x.is_finite()
                || !self.scale_y.is_finite()
            {
                return Err("Alignment parameters must be finite numbers.".into());
            }
            if self.scale_x.abs() < 1e-6 || self.scale_y.abs() < 1e-6 {
                return Err("Alignment scale cannot be zero.".into());
            }
            Transform2D {
                tx: self.tx_mm,
                ty: self.ty_mm,
                rotation: self.rotation_deg.to_radians(),
                sx: self.scale_x,
                sy: self.scale_y,
            }
            .to_affine()
        };

        if self.use_workpiece_pose {
            let Some(pose) = workpiece_to_bed else {
                return Err(
                    "use_workpiece_pose was requested, but no live workpiece alignment is currently tracked."
                        .into(),
                );
            };
            Ok(local.then(pose))
        } else {
            Ok(local)
        }
    }
}

/// Exclusion region in local/workpiece millimetres where stars should not be placed
/// (for example: vent holes, screw bosses, display cutouts, or logos).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum KeepoutZone {
    Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    Circle {
        cx: f64,
        cy: f64,
        radius: f64,
    },
}

impl KeepoutZone {
    /// Whether a disc centred at `(x, y)` with `pad` radius intersects this keepout.
    pub fn hits(&self, x: f64, y: f64, pad: f64) -> bool {
        match *self {
            Self::Rect {
                x: rx,
                y: ry,
                width,
                height,
            } => {
                let x0 = rx.min(rx + width);
                let x1 = rx.max(rx + width);
                let y0 = ry.min(ry + height);
                let y1 = ry.max(ry + height);
                let cx = x.clamp(x0, x1);
                let cy = y.clamp(y0, y1);
                (x - cx).hypot(y - cy) < pad
            }
            Self::Circle { cx, cy, radius } => (x - cx).hypot(y - cy) < radius.max(0.0) + pad,
        }
    }
}

/// Shape of a single generated star-marking glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StarKind {
    /// Classic 4-point concave sparkle (matching Starpress CF-nylon starfields).
    #[default]
    Star4,
    /// 5-point crisp star.
    Star5,
    /// Small circular star dot.
    Dot,
}

/// Explicit star placement in local/workpiece millimetres.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StarGlyph {
    pub x: f64,
    pub y: f64,
    pub radius_mm: f64,
    #[serde(default)]
    pub kind: StarKind,
    #[serde(default)]
    pub rotation_deg: f64,
}

/// Parametric starfield specification for scriptable star marking.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StarfieldSpec {
    #[serde(default = "default_star_width_mm")]
    pub width_mm: f64,
    #[serde(default = "default_star_height_mm")]
    pub height_mm: f64,
    /// If `true` (default), local coordinates span `[-w/2..+w/2, -h/2..+h/2]`.
    /// If `false`, coordinates span `[0..w, 0..h]` (useful for workpiece/CAD frames).
    #[serde(default = "default_true")]
    pub origin_centered: bool,
    /// Deterministic PRNG seed.
    #[serde(default = "default_seed")]
    pub seed: u64,
    /// Target number of 4-point sparkle stars to scatter (ignored if `points` is non-empty and
    /// `scatter_with_points` is false).
    #[serde(default = "default_star_count")]
    pub star_count: usize,
    /// Target number of circular dots to scatter.
    #[serde(default = "default_dot_count")]
    pub dot_count: usize,
    #[serde(default = "default_min_star_mm")]
    pub min_star_mm: f64,
    #[serde(default = "default_max_star_mm")]
    pub max_star_mm: f64,
    #[serde(default = "default_min_dot_mm")]
    pub min_dot_mm: f64,
    #[serde(default = "default_max_dot_mm")]
    pub max_dot_mm: f64,
    /// Inner waist ratio for 4-point / 5-point stars (`0.12..=0.65`).
    #[serde(default = "default_inner_ratio")]
    pub inner_ratio: f64,
    /// Clear border inset from the `width_mm × height_mm` boundary.
    #[serde(default = "default_margin_mm")]
    pub margin_mm: f64,
    /// Minimum clear gap between neighbouring stars/dots.
    #[serde(default = "default_min_gap_mm")]
    pub min_gap_mm: f64,
    /// Keepout zones (holes, vents, connectors, labels) in local millimetres.
    #[serde(default)]
    pub keepouts: Vec<KeepoutZone>,
    /// Automatically drop any star whose aligned outline falls outside the `±34.5 mm` field.
    #[serde(default = "default_true")]
    pub clip_to_field: bool,
    /// Optional explicit stars placed directly by the caller script.
    #[serde(default)]
    pub points: Vec<StarGlyph>,
    /// If `true` and `points` is non-empty, also scatter `star_count`/`dot_count` around `points`.
    #[serde(default)]
    pub scatter_with_points: bool,
}

impl Default for StarfieldSpec {
    fn default() -> Self {
        Self {
            width_mm: default_star_width_mm(),
            height_mm: default_star_height_mm(),
            origin_centered: true,
            seed: default_seed(),
            star_count: default_star_count(),
            dot_count: default_dot_count(),
            min_star_mm: default_min_star_mm(),
            max_star_mm: default_max_star_mm(),
            min_dot_mm: default_min_dot_mm(),
            max_dot_mm: default_max_dot_mm(),
            inner_ratio: default_inner_ratio(),
            margin_mm: default_margin_mm(),
            min_gap_mm: default_min_gap_mm(),
            keepouts: Vec::new(),
            clip_to_field: true,
            points: Vec::new(),
            scatter_with_points: false,
        }
    }
}

/// Request body for `POST /api/script/mark` (and `/api/script/stage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptMarkRequest {
    /// Optional workspace / layer name.
    #[serde(default)]
    pub name: Option<String>,
    /// Replace current Studio objects (`true`, default) or append onto the existing bed (`false`).
    #[serde(default = "default_true")]
    pub replace: bool,
    /// Optional workplace / workpiece alignment transforming artwork into bed millimetres.
    #[serde(default)]
    pub alignment: Option<ScriptAlignment>,
    /// Optional parametric starfield specification.
    #[serde(default)]
    pub stars: Option<StarfieldSpec>,
    /// Optional SVG document string generated by the script.
    #[serde(default)]
    pub svg: Option<String>,
    /// Optional raw Studio scene objects.
    #[serde(default)]
    pub objects: Option<Vec<SceneObject>>,
    /// Optional replacement color rules.
    #[serde(default)]
    pub color_rules: Option<Vec<ColorRule>>,
    /// Optional built-in material preset id (e.g. `"cf-white"`, `"cf-silver"`, `"cf-grey"`,
    /// `"cf-dark"`, `"al-fill"`, `"al-score"`).
    #[serde(default)]
    pub preset: Option<String>,
    /// Optional explicit laser operation overriding `preset`.
    #[serde(default)]
    pub op: Option<LaserOp>,
    /// If `true`, attempt to arm the physical foot pedal after compiling (never fires UV directly).
    #[serde(default)]
    pub arm: bool,
    /// Allow arming with door override (single run only; requires 355 nm eyewear).
    #[serde(default)]
    pub ignore_door: bool,
    /// Allow arming without camera calibration (use red pointer framing to verify).
    #[serde(default)]
    pub ignore_calibration: bool,
}

impl Default for ScriptMarkRequest {
    fn default() -> Self {
        Self {
            name: None,
            replace: true,
            alignment: None,
            stars: None,
            svg: None,
            objects: None,
            color_rules: None,
            preset: None,
            op: None,
            arm: false,
            ignore_door: false,
            ignore_calibration: false,
        }
    }
}

/// Metadata for the latest live camera frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameInfo {
    pub width: u32,
    pub height: u32,
    pub available: bool,
    pub age_ms: Option<u64>,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jpeg_base64: Option<String>,
}

/// Active workplace / workpiece alignment exposed to scripts and rendered on the preview port.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkpieceAlignmentInfo {
    /// `"apriltag"` when derived from tracked AprilTags, `"script"` when provided by a script.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pose: Option<Pose>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rms_mm: Option<f64>,
    pub tags_used: usize,
    /// Transform mapping workpiece-local millimetres to current bed millimetres.
    pub workpiece_to_bed: Affine2D,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub face_to_picture: Option<[f64; 9]>,
}

/// Compact summary of one compiled pass for HUD / script inspection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassBrief {
    pub label: String,
    pub op_badge: String,
    pub passes: u8,
    pub strokes: usize,
    pub polylines: usize,
    pub seconds: f64,
}

/// Exact description of what will be applied on the next foot pedal push.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NextPedalSummary {
    pub mode: WorkspaceMode,
    pub doc_name: String,
    pub doc_version: u64,
    pub compiled_version: Option<u64>,
    pub ready_to_arm: bool,
    pub armed: bool,
    pub will_fire_on_pedal: bool,
    pub refusal: Option<String>,
    pub strokes: usize,
    pub polylines: usize,
    pub passes: usize,
    pub total_seconds: f64,
    pub thermal_risk: ThermalRisk,
    pub bounds: Option<Bounds>,
    pub diagnostics: Vec<StudioDiagnostic>,
    pub pass_summary: Vec<PassBrief>,
}

/// Snapshot returned by `GET /api/script/context` and the preview port's `/state.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptContext {
    pub version: String,
    pub git_hash: String,
    pub mode: WorkspaceMode,
    pub phase: Phase,
    pub armed: bool,
    pub machine: Machine,
    pub calibrated: bool,
    pub camera_map: CameraMap,
    pub bed_orientation: BedOrientation,
    pub field_mm: f64,
    pub field_half_mm: f64,
    pub frame: FrameInfo,
    pub tags: Vec<TagSeen>,
    pub alignment: Option<WorkpieceAlignmentInfo>,
    pub next_pedal: NextPedalSummary,
    pub preview_url: String,
    pub preview_svg_url: String,
    pub preview_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<ToolpathPreview>,
}

/// Response returned by `POST /api/script/mark`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptMarkResponse {
    pub doc_version: u64,
    pub added_ids: Vec<ObjId>,
    pub stars_placed: usize,
    pub alignment_applied: Option<Affine2D>,
    pub warnings: Vec<String>,
    pub next_pedal: NextPedalSummary,
    pub preview_url: String,
    pub preview_svg_url: String,
    pub arm_error: Option<String>,
}

/// Request body for `POST /api/script/arm`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptArmRequest {
    #[serde(default)]
    pub ignore_door: bool,
    #[serde(default)]
    pub ignore_calibration: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Point;

    #[test]
    fn alignment_resolves_rotation_and_translation() {
        let a = ScriptAlignment {
            tx_mm: 10.0,
            ty_mm: -5.0,
            rotation_deg: 90.0,
            ..ScriptAlignment::default()
        };
        let m = a.resolve(None).unwrap();
        let p = m.apply(Point::new(2.0, 0.0));
        assert!((p.x - 10.0).abs() < 1e-9);
        assert!((p.y - (-3.0)).abs() < 1e-9);
    }

    #[test]
    fn alignment_composes_with_workpiece_pose() {
        let pose = Transform2D::translate(5.0, 4.0).to_affine();
        let a = ScriptAlignment {
            tx_mm: 2.0,
            ty_mm: -1.0,
            use_workpiece_pose: true,
            ..ScriptAlignment::default()
        };
        let m = a.resolve(Some(pose)).unwrap();
        let p = m.apply(Point::new(0.0, 0.0));
        assert!((p.x - 7.0).abs() < 1e-9);
        assert!((p.y - 3.0).abs() < 1e-9);
        assert!(a.resolve(None).is_err());
    }

    #[test]
    fn keepout_zones_detect_overlap() {
        let r = KeepoutZone::Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 4.0,
        };
        assert!(r.hits(5.0, 2.0, 0.5));
        assert!(r.hits(10.4, 2.0, 0.5));
        assert!(!r.hits(11.0, 2.0, 0.5));

        let c = KeepoutZone::Circle {
            cx: 0.0,
            cy: 0.0,
            radius: 3.0,
        };
        assert!(c.hits(3.4, 0.0, 0.5));
        assert!(!c.hits(4.0, 0.0, 0.5));
    }
}
