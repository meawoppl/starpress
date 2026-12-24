# Starpress Studio Architecture

**Vision:** Single-user Figma overlaid live on the calibrated camera feed for the ComMarker Omni X (355 nm UV, 12 W galvo), supporting SVG & raster import, parametric shapes/text/QR, Fill / Contour / Cut / Raster operations, per-color, per-layer/group, and per-object laser settings, red-pointer framing, and physical-pedal execution — while preserving the existing AprilTag multi-shot footpress workflow as a first-class mode.

## Non-Negotiable Invariants

1. **Amber 355 nm eyewear palette ("No blue anywhere"):** Warm dark ground, ivory text, amber `#ffb547`, lime/green `#9be564`, vivid orange `#ff7a2f`, crimson `#ff5340`. Every color rule also displays a non-color text/pattern badge.
2. **Physical pedal consent only:** No browser endpoint ever fires the laser. Pressing & releasing the physical pedal while `Ready` freezes `(doc_version, compiled_toolpath, axis)` (and `Fit` in Shots mode). **Any document edit while armed immediately disarms.**
3. **Short, dark-ended lists (`<= 500 bytes`, `<= 250 ms`):** Every list begins and ends dark (`laser_gate(false)`), is supervised between lists, and is recorded on disk before emission.
4. **Vision promptness on Pi 4:** Toolpath compilation and SVG/image import run via `tokio::task::spawn_blocking` and never block `vision` or hold the `Engine` mutex.
5. **Exact coordinate frames (defined in `shared/src/camera.rs`):**
   - `bed_mm`: origin `(0, 0)` at laser field centre, `+x` right in camera picture, `+y` down in camera picture (matches Figma & SVG). Reachable field: `[-34.5, +34.5]` mm (`shared::FIELD_HALF_MM`).
   - `galvo_mm`: `galvo = (-bed.y, -bed.x)`, `bed = (-galvo.y, -galvo.x)`.
   - `picture_px`: 2028 × 1520 sensor pixels via exact `shared::CameraMap` (`h: [f64; 8]`, `k: f64`).
6. **Raspberry Pi 4 target compatibility:** Keep the Pi 4 `.cargo/config.toml` AES/SHA-disabled flags intact (`-aes,-sha2,-sha3`) so cross-compiled binaries run cleanly on Cortex-A72 without illegal instructions.

---

## Crate Breakdown

### 1. `shared/`
- `shared/src/camera.rs`: `CameraMap`, `bed_to_galvo`, `galvo_to_bed`, `bed_in_field`, `FIELD_HALF_MM`.
- `shared/src/doc.rs`: `WorkspaceMode`, `Document`, `SceneObject`, `Transform2D`, `Affine2D`, `VectorPath`, `PathCmd`, `PrimitiveShape`, `ObjectKind`, `LaserPen`, `FillParams`, `ContourParams`, `CutParams`, `RasterParams`, `DitherMode`, `OpKind`, `LaserOp`, `OpBinding`, `ColorRule`, `MaterialPreset`, `ThermalRisk`, `ToolpathPreview`.
- `shared/src/lib.rs`: Extended `Live`, `ServerMsg`, `ClientMsg`, `ImportResponse`, HTTP path constants.

### 2. `art/src/studio/`
Studio-specific import and toolpath compilation alongside the existing Shots crates (`design.rs`, `hatch.rs`, `plan.rs`):

Public API in `art::studio`:
```rust
pub trait AssetLookup {
    fn get_bytes(&self, asset_id: &str) -> Option<&[u8]>;
}

pub struct ImportOutcome {
    pub added_ids: Vec<shared::ObjId>,
    pub warnings: Vec<String>,
    /// Embedded images extracted as `(asset_id, raw_bytes)` for backend storage.
    pub embedded_images: Vec<(String, Vec<u8>)>,
}

pub struct CompiledPass {
    pub label: String,
    pub op_badge: String,
    pub color: shared::Rgba,
    pub pen: shared::LaserPen,
    pub cooldown_ms: u32,
    /// Discrete mark segments in bed mm with originating object id.
    pub strokes: Vec<(shared::ObjId, shared::Point, shared::Point)>,
    /// Continuous polylines in bed mm with originating object id and `closed` flag.
    pub polylines: Vec<(shared::ObjId, Vec<shared::Point>, bool)>,
    pub seconds: f64,
}

pub struct CompiledJob {
    pub doc_version: u64,
    pub passes: Vec<CompiledPass>,
    pub preview: shared::ToolpathPreview,
}

pub fn import_svg(
    doc: &mut shared::Document,
    name: &str,
    svg: &str,
) -> Result<ImportOutcome, String>;

pub fn compile_document(
    doc: &shared::Document,
    assets: &dyn AssetLookup,
) -> CompiledJob;
```

Capabilities in `art/src/studio/`:
- `svg_import.rs`: General-purpose SVG importer (`usvg` + `roxmltree` + `svgtypes` + `kurbo`) preserving `<g>` group/layer tree, open & closed Bézier paths (`PathCmd`) including compound subpaths with holes, fill & stroke colors (auto-matching or adding `ColorRule`s), accurate physical unit conversion (`mm`/`cm`/`in`/`pt`/`px`), centering oversized or off-origin artwork onto `(0, 0)` bed origin, extracting embedded base64 images, and emitting explicit warnings for un-outlined `<text>` or unsupported constructs.
- `geometry.rs`: Adaptive `kurbo` Bézier flattening (`0.02 mm` tolerance), polygon kerf offsetting (miter-limited), inner-before-outer contour nesting sort, nearest-neighbor rapid-jump ordering, built-in vector font (Hack) for `PrimitiveShape::Text` (zero system font dependencies), and vector QR matrix generator for `PrimitiveShape::QrCode`.
- `hatch.rs`: Configurable fill hatcher (arbitrary angle, pitch `0.02..=2.0 mm`, unidirectional/bidirectional, cross-hatch, inset, optional perimeter outline pass, even-odd & nonzero winding, banded travel minimization).
- `contour.rs`: Continuous contour & multi-pass cut generator (kerf offset, inner-first ordering, holding tabs along outer cuts, multi-pass repetition, thermal risk scoring).
- `raster.rs`: JPEG (`zune-jpeg`) + PNG image decoding, resampling to target `dpi`, brightness/contrast/invert, Floyd-Steinberg / Atkinson / Bayer 4×4 / Threshold / GrayscaleLevels dithering, run-length scanline stroke merging, optional bidirectional scan and overscan.
- `compiler.rs`: Walks visible `Document` objects in priority order (`Raster -> Fill -> Contour -> Cut`), resolves ops & world affines, validates `LaserPen`, checks `bed_in_field` (`±34.5 mm`), classifies `ThermalRisk`, builds `CompiledJob` + `ToolpathPreview`.

### 3. `laser/`, `scene/`, `backend/`
- `laser/src/records.rs` & `laser/src/sim.rs`:
  - `StudioGroup { pub pen: shared::LaserPen, pub strokes: Vec<Stroke>, pub polylines: Vec<Vec<Point>> }`.
  - `marking_studio(groups: &[StudioGroup]) -> Result<Vec<List>, Fault>`: emits hardware-valid lists (`<= 500 bytes`, `<= 250 ms`, `laser_gate(false)` at both ends), supporting chained `MARK` polylines when `pen.continuous_polylines` is true, configurable jump speed & delays, and `pen.passes` repetition.
  - `framing(polygon: &[Point]) -> Result<List, Fault>` and `framing_polygons(polygons: &[Vec<Point>], phase: &mut f64) -> Result<List, Fault>`: safe red-pointer-only (`is_dark() == true`) closed outline loops in galvo mm, blanking the red pointer during dark jumps between multiple polygons.
- `scene/src/lib.rs`: `--simulate` camera renderer supporting clearing marks (`clear_marks`) and displaying Studio bed marks (flat scrap plate centered on bed, or AprilTag part in `Shots` mode).
- `backend/`:
  - `backend/src/studio.rs`: Atomic persistence of `DATA_DIR/workspace.json`, asset storage in `DATA_DIR/assets/{id}`, projects & run history, and HTTP routes:
    - `POST /api/studio/import-svg` (query `?name=...`, raw SVG body, max 16 MB) → runs `art::studio::import_svg` in `spawn_blocking`, stores extracted assets, updates workspace, triggers async compile, broadcasts `ServerMsg::Document` & `ServerMsg::StudioPreview`, returns `ImportResponse`.
    - `POST /api/studio/import-image` (query `?name=...`, raw PNG/JPEG body, max 16 MB) → inspects dimensions, normalizes EXIF orientation, stores asset, appends `ObjectKind::Raster`, broadcasts & returns `ImportResponse`.
    - `GET /api/studio/assets/{id}` → serves stored raster asset with proper `Content-Type` for browser canvas preview.
    - `GET /api/studio/preview` → returns latest compiled `ToolpathPreview` JSON.
  - `backend/src/engine.rs` & `backend/src/handlers/websocket.rs`:
    - `Mode::Studio`, `WorkspaceMode` switching (always disarms), single- or multi-polygon red-pointer `Frame` task (safe, `is_dark()`, cancels on Arm/Stop), live Head Z height reporting (`head_z_mm` & `calibrated_z_mm`), `ClearBenchMarks` in `--simulate`.
    - Stores `StudioCompiled` produced off-thread in `spawn_blocking`.
    - On `ClientMsg::UpdateDocument`: immediately disarms if armed, saves document, schedules off-thread compile, broadcasts `Document` + `StudioPreview`.
    - On `ClientMsg::ArmStudio { ignore_door }`: requires valid calibration, non-empty `valid_to_arm` compiled job matching current `doc.version`, door closed (or `ignore_door`), captures clear-view baseline over the ±34.5 mm bed quad (`Motion`).
    - On physical pedal press-and-release in `Mode::Studio`: freezes `(doc_version, compiled_job, axis)`, runs `Checking` + full `Marking` supervision (motion/intrusion/door/head-Z/pedal/overdue/blind), records run on disk before emission, settles after completion.

### 4. `frontend/`
Single-user **Figma-on-Live-Video Studio** in Yew + WASM + WebGL:
- `frontend/src/webgl_video.rs`: GPU-accelerated WebGL live MJPEG rectifier using `shared::CameraMap` (exact radial undistortion + projective rectification onto true bed mm plane), with Raw Camera toggle & automatic fallback.
- `frontend/src/viewport.rs`: Smooth pan & zoom camera (mouse wheel zoom + middle/Space-drag pan, trackpad 2-finger pan + pinch-to-zoom, Auto/Pad/Mouse mode toggle), mm rulers, toggleable mm snap grid, screen ↔ bed mm transforms, keyboard zoom shortcuts.
- `frontend/src/editor.rs`: Client-side document store with **50-step Undo/Redo history**, marquee & click selection, multi-select, rigid group/ungroup (clicking any member selects/moves the whole group; double-click to enter a group), hover highlight sync between Layers panel and stage, 8-point resize + rotation gizmo with live numeric HUD, smart alignment guides, two-mode framing (`AllBounds` vs `Individual`), keyboard shortcuts (`V`/`H`/`R`/`O`/`L`/`T`/`Q`/`F`/`Esc`/`Ctrl+Z`/`Ctrl+D`/`Ctrl+G`/`Delete`/Arrow nudge), drag-and-drop SVG & image upload, optimistic 60fps local manipulation committing `UpdateDocument` on release.
- `frontend/src/layers.rs`: Collapsible left panel with hierarchical Layers tree (visibility, lock, reorder, rename, hover highlight, op badge) + Color-to-Operation rules palette (select by color, edit shared rule, reorder priority).
- `frontend/src/inspector.rs`: Collapsible right panel with Align & Distribute, numeric Transform (`X`/`Y`/`W`/`H`/lock/rotation/flip/fit-to-field), Material Presets picker (Verified vs Untested clearly tagged), full Fill/Contour/Cut/Raster + advanced laser timing controls, thermal risk warnings, two-mode Red Pointer Frame (`One Box` / `Each Item`), Arm/Disarm controls, and collapsible Simulator drawer.
- `frontend/src/studio_stage.rs`: Unified interactive stage combining WebGL rectified video + dimmed overlay + compound-path SVG vectors (preserving glyph/shape holes via `fill-rule`) + raster objects + live compiled toolpaths & rapid jumps + live Head Z HUD + 69×69 mm field boundary + bench-readable status sign, with instant mode switch to Guided Multi-Shot mode.
