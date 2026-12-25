//! General-purpose Starpress Studio SVG importer, geometry, hatch, contour, cut, and raster compiler.
//!
//! Public interface contract locked in `docs/STUDIO_ARCHITECTURE.md`.

use shared::{Document, LaserPen, ObjId, Point, Rgba, ToolpathPreview};

/// Pure read-only lookup for uploaded raster image bytes (PNG/JPEG) by `asset_id`.
pub trait AssetLookup {
    fn get_bytes(&self, asset_id: &str) -> Option<&[u8]>;
}

/// Empty asset lookup for documents without raster images.
pub struct NoAssets;

impl AssetLookup for NoAssets {
    fn get_bytes(&self, _asset_id: &str) -> Option<&[u8]> {
        None
    }
}

/// Result of importing an SVG into an existing [`Document`].
#[derive(Debug, Clone, PartialEq)]
pub struct ImportOutcome {
    pub added_ids: Vec<ObjId>,
    pub warnings: Vec<String>,
    /// Embedded bitmaps extracted as `(asset_id, raw_bytes)` for backend storage.
    pub embedded_images: Vec<(String, Vec<u8>)>,
}

/// One compiled pass ready for execution by `laser::records::marking_studio`.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledPass {
    pub label: String,
    pub op_badge: String,
    pub color: Rgba,
    pub pen: LaserPen,
    pub cooldown_ms: u32,
    /// Downward Z step in millimetres between Z-stepped cut layers (0 = flat).
    pub z_step_mm: f64,
    /// Total number of Z layers to execute for this pass (1 = flat).
    pub z_steps: u8,
    /// Discrete mark segments in bed mm with originating object id.
    pub strokes: Vec<(ObjId, Point, Point)>,
    /// Continuous polylines in bed mm with originating object id and `closed` flag.
    pub polylines: Vec<(ObjId, Vec<Point>, bool)>,
    pub seconds: f64,
}

/// Full compiled Studio job plus lightweight browser preview.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledJob {
    pub doc_version: u64,
    pub passes: Vec<CompiledPass>,
    pub preview: ToolpathPreview,
}

/// Imports an SVG string into `doc`, preserving hierarchy, open/closed paths, colors, and units.
pub fn import_svg(doc: &mut Document, name: &str, svg: &str) -> Result<ImportOutcome, String> {
    svg_import::import(doc, name, svg)
}

/// Resolve a snapshot in bed millimetres. The driver repeats each pass according to its pen.
pub fn compile_document(doc: &Document, assets: &dyn AssetLookup) -> CompiledJob {
    compiler::compile(doc, assets)
}

/// Generates a labeled UV material test matrix centered on the bed.
pub fn generate_test_grid(
    doc: &mut Document,
    req: &shared::TestGridRequest,
) -> Result<Vec<ObjId>, String> {
    test_grid::generate(doc, req)
}

/// Exports the Studio document as a clean physical-mm SVG file.
pub fn export_svg(doc: &Document) -> String {
    svg_export::export(doc)
}

mod compiler;
mod contour;
mod geometry;
mod hatch;
mod raster;
mod svg_export;
mod svg_import;
mod test_grid;
#[cfg(test)]
mod tests;
