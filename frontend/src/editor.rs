//! Figma-grade client-side Studio editor state, undo/redo history, transforms,
//! smart alignment guides, grouping, alignment/distribution, and color rules.

use shared::{
    Bounds, ColorRule, Document, LaserOp, Level, ObjId, ObjectKind, OpBinding, OpKind, Point,
    PrimitiveShape, Rgba, SceneObject, ToolpathPreview, Transform2D, FIELD_HALF_MM,
};
use std::rc::Rc;
use yew::prelude::*;

const MAX_UNDO: usize = 60;

/// Laser-readiness state for a scene object, shared by the layers panel and vector overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectLaserStatus {
    /// Visible, enabled, inside the 69 x 69 mm field, and valid to laser.
    Ready,
    /// Intentionally non-marking (hidden, disabled, or reference guide).
    NotMarking(&'static str),
    /// Extends outside the 69 x 69 mm laser field — will not be lasered and blocks arming.
    OutOfBounds,
    /// Blocking pen/geometry error — will not be lasered and blocks arming.
    Invalid(String),
}

impl ObjectLaserStatus {
    pub fn is_problem(&self) -> bool {
        matches!(self, Self::OutOfBounds | Self::Invalid(_))
    }

    pub fn tooltip(&self) -> Option<String> {
        match self {
            Self::Ready => None,
            Self::NotMarking(msg) => Some((*msg).to_string()),
            Self::OutOfBounds => {
                Some("Out of bounds (outside 69 × 69 mm field) — will not be lasered".to_string())
            }
            Self::Invalid(msg) => Some(format!("Not ready to laser: {msg}")),
        }
    }
}

/// Evaluates whether an object is ready to be lasered, using live local bounds
/// plus server-compiled diagnostics/OOB when the preview matches `doc.version`.
pub fn object_laser_status(
    doc: &Document,
    id: ObjId,
    preview: Option<&ToolpathPreview>,
) -> ObjectLaserStatus {
    let Some(obj) = doc.get(id) else {
        return ObjectLaserStatus::Ready;
    };
    if !doc.effective_visible(id) {
        return ObjectLaserStatus::NotMarking("Hidden — will not be lasered");
    }
    let current_preview = preview.filter(|pr| pr.doc_version == doc.version);
    if matches!(obj.kind, ObjectKind::Group) {
        if current_preview.is_some_and(|pr| pr.out_of_field.contains(&id)) {
            return ObjectLaserStatus::OutOfBounds;
        }
        return ObjectLaserStatus::Ready;
    }

    let Some((_, op)) = doc.resolve_op(id) else {
        return ObjectLaserStatus::NotMarking("No laser operation assigned — will not be lasered");
    };
    if !op.enabled {
        return ObjectLaserStatus::NotMarking("Operation disabled (OFF) — will not be lasered");
    }
    if matches!(op.kind, OpKind::Reference) {
        return ObjectLaserStatus::NotMarking(
            "Reference guide (REF) — visual only, will not be lasered",
        );
    }

    let local_oob = doc.world_bounds(id).is_some_and(|b| {
        b.min.x < -FIELD_HALF_MM - 1e-3
            || b.max.x > FIELD_HALF_MM + 1e-3
            || b.min.y < -FIELD_HALF_MM - 1e-3
            || b.max.y > FIELD_HALF_MM + 1e-3
    });
    let server_oob = current_preview.is_some_and(|pr| pr.out_of_field.contains(&id));
    if local_oob || server_oob {
        return ObjectLaserStatus::OutOfBounds;
    }

    if op.pen.laser_on_delay_us > 0 {
        return ObjectLaserStatus::Invalid("laser-on delay must be 0 µs".into());
    }
    if let Err(err) = op.pen.validate() {
        return ObjectLaserStatus::Invalid(err);
    }
    if let Some(diag) = current_preview.and_then(|pr| {
        pr.diagnostics
            .iter()
            .find(|d| d.level == Level::Danger && d.obj_id == Some(id))
    }) {
        return ObjectLaserStatus::Invalid(diag.message.clone());
    }

    ObjectLaserStatus::Ready
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    #[default]
    Select,
    Pan,
    Rect,
    Ellipse,
    Line,
    Polygon,
    Text,
    QrCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FrameMode {
    /// One large bounding box enclosing all printed (visible, enabled, non-reference) items.
    #[default]
    AllBounds,
    /// Separate small bounding boxes traced around each individual printed item.
    Individual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverTarget {
    Object(ObjId),
    ColorRule(ObjId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignKind {
    Left,
    CenterH,
    Right,
    Top,
    CenterV,
    Bottom,
    CenterField,
    FitField,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapGuide {
    pub vertical: bool,
    pub coord: f64,
    pub from: f64,
    pub to: f64,
    pub label: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditorState {
    pub doc: Document,
    /// Last revision received from server so we don't clobber an active local edit.
    pub server_version: u64,
    /// Last WebSocket connection number synced from server.
    pub last_conn: u32,
    /// Incremented whenever the user commits a document change that should be sent to backend.
    pub commit_seq: u64,
    pub undo: Vec<Document>,
    pub redo: Vec<Document>,
    pub selected: Vec<ObjId>,
    pub active_rule: Option<ObjId>,
    pub tool: Tool,
    pub frame_mode: FrameMode,
    pub rectified: bool,
    pub show_grid: bool,
    pub snap_grid: bool,
    pub snap_guides: bool,
    pub grid_mm: f64,
    pub show_toolpaths: bool,
    pub show_jumps: bool,
    pub video_dimmer: f32,
    pub guides: Vec<SnapGuide>,
    /// Live numeric pill shown near cursor while dragging/resizing/rotating.
    pub hud_text: Option<String>,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            doc: Document::default(),
            server_version: 0,
            last_conn: 0,
            commit_seq: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            selected: Vec::new(),
            active_rule: None,
            tool: Tool::Select,
            frame_mode: FrameMode::AllBounds,
            rectified: true,
            show_grid: true,
            snap_grid: false,
            snap_guides: true,
            grid_mm: 1.0,
            show_toolpaths: true,
            show_jumps: false,
            video_dimmer: 0.85,
            guides: Vec::new(),
            hud_text: None,
        }
    }
}

#[derive(Clone)]
pub enum EditorAction {
    SyncFromServer {
        doc: Document,
        connection: u32,
    },
    SetTool(Tool),
    SetFrameMode(FrameMode),
    Select(Vec<ObjId>),
    ToggleSelect(ObjId),
    SelectAll,
    SelectRule(Option<ObjId>),
    SelectByColor(Rgba),
    SetRectified(bool),
    ToggleGrid,
    ToggleSnapGrid,
    ToggleSnapGuides,
    SetGridMm(f64),
    ToggleToolpaths,
    ToggleJumps,
    SetDimmer(f32),
    SetGuides(Vec<SnapGuide>, Option<String>),
    /// Live in-flight preview mutation (does NOT push undo or send WS yet).
    PreviewTransform(Vec<(ObjId, Transform2D)>),
    /// Commit the current document (pushes prior snapshot to undo & sends WS).
    CommitSnapshot(Document),
    Undo,
    Redo,
    DeleteSelected,
    DuplicateSelected,
    GroupSelected,
    UngroupSelected,
    AlignSelected(AlignKind),
    NudgeSelected(f64, f64),
    FlipSelected {
        horizontal: bool,
    },
    ToggleVisible(ObjId),
    ToggleLocked(ObjId),
    RenameObject(ObjId, String),
    MoveOrder {
        id: ObjId,
        delta: i32,
    },
    AddPrimitive {
        shape: PrimitiveShape,
        pos: Point,
        name: String,
        swatch: Rgba,
        op: OpBinding,
    },
    SetObjectOp(Vec<ObjId>, OpBinding),
    SetObjectSwatch(Vec<ObjId>, Rgba),
    SetObjectTransform(ObjId, Transform2D),
    UpdatePrimitive(ObjId, PrimitiveShape),
    SetRasterSize(ObjId, f64, f64),
    UpdateColorRule(ColorRule),
    AddColorRule(ColorRule),
    DeleteColorRule(ObjId),
    MoveRulePriority {
        id: ObjId,
        delta: i32,
    },
    SetDocName(String),
}

impl EditorState {
    pub fn selection_bounds(&self) -> Option<Bounds> {
        let mut pts = Vec::new();
        for &id in &self.selected {
            if let Some(b) = self.doc.world_bounds(id) {
                pts.push(b.min);
                pts.push(b.max);
            }
        }
        Bounds::of(pts)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Top-level selectable ids (excluding descendants of already-selected groups).
    pub fn effective_selected_roots(&self) -> Vec<ObjId> {
        let sel = &self.selected;
        sel.iter()
            .copied()
            .filter(|&id| {
                let mut cur = self.doc.get(id).and_then(|o| o.parent);
                let mut depth = 0;
                while let Some(pid) = cur {
                    if depth > 32 {
                        break;
                    }
                    depth += 1;
                    if sel.contains(&pid) {
                        return false;
                    }
                    cur = self.doc.get(pid).and_then(|o| o.parent);
                }
                true
            })
            .collect()
    }

    /// Walks up the parent chain and returns the highest enclosing group (or `id` itself if ungrouped).
    pub fn topmost_group_or_self(&self, id: ObjId) -> ObjId {
        let mut top = id;
        let mut cur = self.doc.get(id).and_then(|o| o.parent);
        let mut depth = 0;
        while let Some(pid) = cur {
            if depth > 64 {
                break;
            }
            depth += 1;
            if self
                .doc
                .get(pid)
                .is_some_and(|o| matches!(o.kind, ObjectKind::Group))
            {
                top = pid;
            }
            cur = self.doc.get(pid).and_then(|o| o.parent);
        }
        top
    }

    /// If `id` is inside a group, returns its topmost enclosing group id.
    pub fn enclosing_group(&self, id: ObjId) -> Option<ObjId> {
        let top = self.topmost_group_or_self(id);
        (top != id).then_some(top)
    }

    /// True if `id` is selected directly or is a descendant of a selected group.
    pub fn is_effectively_selected(&self, id: ObjId) -> bool {
        if self.selected.contains(&id) {
            return true;
        }
        let mut cur = self.doc.get(id).and_then(|o| o.parent);
        let mut depth = 0;
        while let Some(pid) = cur {
            if depth > 64 {
                break;
            }
            depth += 1;
            if self.selected.contains(&pid) {
                return true;
            }
            cur = self.doc.get(pid).and_then(|o| o.parent);
        }
        false
    }

    /// Spatial transform targets: promotes any selected child inside a group to its topmost enclosing
    /// group so grouped elements cannot be moved, resized, rotated, or aligned independently.
    pub fn effective_transform_roots(&self) -> Vec<ObjId> {
        let mut out = Vec::new();
        for &id in &self.selected {
            let root = self.topmost_group_or_self(id);
            if !out.contains(&root) {
                out.push(root);
            }
        }
        out
    }

    /// World bounding box of the spatial transform targets (enclosing groups for grouped children).
    pub fn transform_bounds(&self) -> Option<Bounds> {
        let mut pts = Vec::new();
        for id in self.effective_transform_roots() {
            if let Some(b) = self.doc.world_bounds(id) {
                pts.push(b.min);
                pts.push(b.max);
            }
        }
        Bounds::of(pts)
    }

    /// True when the current selection contains a group or an object inside a group.
    pub fn can_ungroup(&self) -> bool {
        self.selected.iter().any(|&id| {
            self.doc
                .get(id)
                .is_some_and(|o| matches!(o.kind, ObjectKind::Group))
                || self.enclosing_group(id).is_some()
        })
    }

    /// Computes smart alignment guides and snapped `(dx, dy)` delta for moving `moving_ids`.
    pub fn compute_snap(
        &self,
        moving_ids: &[ObjId],
        raw_bounds: Bounds,
        tol_mm: f64,
    ) -> (f64, f64, Vec<SnapGuide>) {
        if !self.snap_guides {
            return (0.0, 0.0, Vec::new());
        }
        let moving_subtree = Self::collect_subtree(&self.doc, moving_ids);
        let mut x_targets: Vec<(f64, &'static str, f64, f64)> = vec![
            (0.0, "Bed X=0", -FIELD_HALF_MM, FIELD_HALF_MM),
            (-FIELD_HALF_MM, "Field L", -FIELD_HALF_MM, FIELD_HALF_MM),
            (FIELD_HALF_MM, "Field R", -FIELD_HALF_MM, FIELD_HALF_MM),
        ];
        let mut y_targets: Vec<(f64, &'static str, f64, f64)> = vec![
            (0.0, "Bed Y=0", -FIELD_HALF_MM, FIELD_HALF_MM),
            (-FIELD_HALF_MM, "Field T", -FIELD_HALF_MM, FIELD_HALF_MM),
            (FIELD_HALF_MM, "Field B", -FIELD_HALF_MM, FIELD_HALF_MM),
        ];
        for obj in &self.doc.objects {
            if moving_subtree.contains(&obj.id) || !self.doc.effective_visible(obj.id) {
                continue;
            }
            if matches!(obj.kind, ObjectKind::Group) {
                continue;
            }
            if let Some(b) = self.doc.world_bounds(obj.id) {
                let c = b.centre();
                x_targets.push((b.min.x, "Edge", b.min.y, b.max.y));
                x_targets.push((c.x, "Center", b.min.y, b.max.y));
                x_targets.push((b.max.x, "Edge", b.min.y, b.max.y));
                y_targets.push((b.min.y, "Edge", b.min.x, b.max.x));
                y_targets.push((c.y, "Center", b.min.x, b.max.x));
                y_targets.push((b.max.y, "Edge", b.min.x, b.max.x));
            }
        }

        let rc = raw_bounds.centre();
        let x_probes = [raw_bounds.min.x, rc.x, raw_bounds.max.x];
        let y_probes = [raw_bounds.min.y, rc.y, raw_bounds.max.y];

        let mut best_x: Option<(f64, f64, SnapGuide)> = None;
        for px in x_probes {
            for &(tx, label, y0, y1) in &x_targets {
                let d = tx - px;
                if d.abs() <= tol_mm && best_x.as_ref().is_none_or(|b| d.abs() < b.0) {
                    best_x = Some((
                        d.abs(),
                        d,
                        SnapGuide {
                            vertical: true,
                            coord: tx,
                            from: y0.min(raw_bounds.min.y) - 3.0,
                            to: y1.max(raw_bounds.max.y) + 3.0,
                            label,
                        },
                    ));
                }
            }
        }

        let mut best_y: Option<(f64, f64, SnapGuide)> = None;
        for py in y_probes {
            for &(ty, label, x0, x1) in &y_targets {
                let d = ty - py;
                if d.abs() <= tol_mm && best_y.as_ref().is_none_or(|b| d.abs() < b.0) {
                    best_y = Some((
                        d.abs(),
                        d,
                        SnapGuide {
                            vertical: false,
                            coord: ty,
                            from: x0.min(raw_bounds.min.x) - 3.0,
                            to: x1.max(raw_bounds.max.x) + 3.0,
                            label,
                        },
                    ));
                }
            }
        }

        let mut guides = Vec::new();
        let dx = best_x.map_or(0.0, |(_, d, g)| {
            guides.push(g);
            d
        });
        let dy = best_y.map_or(0.0, |(_, d, g)| {
            guides.push(g);
            d
        });
        (dx, dy, guides)
    }

    fn push_undo(&mut self, before: Document) {
        self.undo.push(before);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn commit(&mut self, before: Document) {
        self.push_undo(before);
        self.doc.bump();
        self.commit_seq += 1;
        self.guides.clear();
        self.hud_text = None;
    }

    fn collect_subtree(doc: &Document, roots: &[ObjId]) -> Vec<ObjId> {
        let mut all = Vec::new();
        let mut stack: Vec<ObjId> = roots.to_vec();
        while let Some(id) = stack.pop() {
            if !all.contains(&id) {
                all.push(id);
                for o in &doc.objects {
                    if o.parent == Some(id) {
                        stack.push(o.id);
                    }
                }
            }
        }
        all
    }

    /// World bounding boxes for every printable (visible, enabled, non-reference)
    /// leaf object in the document, ordered along a short nearest-neighbor tour.
    pub fn printable_item_bounds(&self) -> Vec<Bounds> {
        let mut items: Vec<Bounds> = self
            .doc
            .objects
            .iter()
            .filter(|o| !matches!(o.kind, ObjectKind::Group))
            .filter(|o| self.doc.effective_visible(o.id))
            .filter(|o| {
                self.doc
                    .resolve_op(o.id)
                    .is_some_and(|(_, op)| op.enabled && !matches!(op.kind, OpKind::Reference))
            })
            .filter_map(|o| self.doc.world_bounds(o.id))
            .collect();

        if items.len() <= 2 {
            return items;
        }

        // Start from the top-left-most item and greedily visit the nearest remaining center
        // so the red pointer glides smoothly between neighboring items.
        let start = items
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                a.min
                    .y
                    .total_cmp(&b.min.y)
                    .then_with(|| a.min.x.total_cmp(&b.min.x))
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        let mut ordered = Vec::with_capacity(items.len());
        ordered.push(items.swap_remove(start));
        while !items.is_empty() {
            let here = ordered.last().unwrap().centre();
            let next = items
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    here.distance(a.centre())
                        .total_cmp(&here.distance(b.centre()))
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            ordered.push(items.swap_remove(next));
        }
        ordered
    }

    /// Bed-mm polygons to trace with the red pilot pointer under the given `FrameMode`.
    pub fn frame_polygons_for(
        &self,
        mode: FrameMode,
        preview: Option<&ToolpathPreview>,
    ) -> Vec<Vec<Point>> {
        match mode {
            FrameMode::AllBounds => {
                let fresh_bounds = preview
                    .filter(|pr| pr.doc_version == self.doc.version)
                    .and_then(|pr| pr.bounds);
                let bounds = fresh_bounds.or_else(|| {
                    let mut acc: Option<Bounds> = None;
                    for b in self.printable_item_bounds() {
                        acc = Some(match acc {
                            Some(cur) => Bounds {
                                min: Point::new(cur.min.x.min(b.min.x), cur.min.y.min(b.min.y)),
                                max: Point::new(cur.max.x.max(b.max.x), cur.max.y.max(b.max.y)),
                            },
                            None => b,
                        });
                    }
                    acc
                });
                bounds
                    .map(|b| vec![b.corners().to_vec()])
                    .unwrap_or_default()
            }
            FrameMode::Individual => self
                .printable_item_bounds()
                .into_iter()
                .map(|b| b.corners().to_vec())
                .collect(),
        }
    }

    /// Bed-mm polygons to trace with the red pilot pointer under the active `frame_mode`.
    pub fn frame_polygons(&self, preview: Option<&ToolpathPreview>) -> Vec<Vec<Point>> {
        self.frame_polygons_for(self.frame_mode, preview)
    }
}

impl Reducible for EditorState {
    type Action = EditorAction;

    fn reduce(self: Rc<Self>, action: EditorAction) -> Rc<Self> {
        let mut s = (*self).clone();
        match action {
            EditorAction::SyncFromServer { doc, connection } => {
                let reconnected = connection != s.last_conn;
                // Ignore only in-flight echoes of older accepted edits while the user
                // has already advanced locally. Still accept newer docs (imports),
                // reconnects, and refusal resends (where server version did not advance).
                let is_stale_echo = !reconnected
                    && s.server_version > 0
                    && doc.version > s.server_version
                    && doc.version < s.doc.version;
                s.last_conn = connection;
                s.server_version = doc.version;
                if !is_stale_echo && s.doc != doc {
                    s.doc = doc;
                    s.selected.retain(|id| s.doc.get(*id).is_some());
                    if let Some(rid) = s.active_rule {
                        if !s.doc.color_rules.iter().any(|r| r.id == rid) {
                            s.active_rule = None;
                        }
                    }
                }
            }
            EditorAction::SetTool(tool) => s.tool = tool,
            EditorAction::SetFrameMode(mode) => s.frame_mode = mode,
            EditorAction::Select(ids) => {
                s.selected = ids;
                if !s.selected.is_empty() {
                    s.active_rule = None;
                }
            }
            EditorAction::ToggleSelect(id) => {
                if let Some(pos) = s.selected.iter().position(|&x| x == id) {
                    s.selected.remove(pos);
                } else {
                    s.selected.push(id);
                    s.active_rule = None;
                }
            }
            EditorAction::SelectAll => {
                s.selected = s
                    .doc
                    .objects
                    .iter()
                    .filter(|o| o.parent.is_none() && o.visible && !o.locked)
                    .map(|o| o.id)
                    .collect();
                s.active_rule = None;
            }
            EditorAction::SelectRule(rid) => {
                s.active_rule = rid;
                if rid.is_some() {
                    s.selected.clear();
                }
            }
            EditorAction::SelectByColor(color) => {
                s.selected = s
                    .doc
                    .objects
                    .iter()
                    .filter(|o| {
                        !matches!(o.kind, ObjectKind::Group)
                            && o.swatch_color
                                .is_some_and(|c| c.rgb_dist_sq(color) <= 48 * 48 * 3)
                    })
                    .map(|o| o.id)
                    .collect();
                s.active_rule = None;
            }
            EditorAction::SetRectified(r) => s.rectified = r,
            EditorAction::ToggleGrid => s.show_grid = !s.show_grid,
            EditorAction::ToggleSnapGrid => s.snap_grid = !s.snap_grid,
            EditorAction::ToggleSnapGuides => s.snap_guides = !s.snap_guides,
            EditorAction::SetGridMm(g) => s.grid_mm = g,
            EditorAction::ToggleToolpaths => s.show_toolpaths = !s.show_toolpaths,
            EditorAction::ToggleJumps => s.show_jumps = !s.show_jumps,
            EditorAction::SetDimmer(d) => s.video_dimmer = d.clamp(0.15, 1.0),
            EditorAction::SetGuides(guides, hud) => {
                s.guides = guides;
                s.hud_text = hud;
            }
            EditorAction::PreviewTransform(updates) => {
                for (id, xf) in updates {
                    if let Some(o) = s.doc.get_mut(id) {
                        o.transform = xf;
                    }
                }
            }
            EditorAction::CommitSnapshot(before) => {
                if before != s.doc {
                    s.commit(before);
                } else {
                    s.guides.clear();
                    s.hud_text = None;
                }
            }
            EditorAction::Undo => {
                if let Some(prev) = s.undo.pop() {
                    s.redo.push(s.doc.clone());
                    let next_ver = s.doc.version + 1;
                    s.doc = prev;
                    s.doc.version = next_ver;
                    s.selected.retain(|id| s.doc.get(*id).is_some());
                    s.commit_seq += 1;
                }
            }
            EditorAction::Redo => {
                if let Some(next) = s.redo.pop() {
                    s.undo.push(s.doc.clone());
                    let next_ver = s.doc.version + 1;
                    s.doc = next;
                    s.doc.version = next_ver;
                    s.selected.retain(|id| s.doc.get(*id).is_some());
                    s.commit_seq += 1;
                }
            }
            EditorAction::DeleteSelected => {
                let roots: Vec<ObjId> = s
                    .effective_selected_roots()
                    .into_iter()
                    .filter(|&id| !s.doc.effective_locked(id))
                    .collect();
                if !roots.is_empty() {
                    let before = s.doc.clone();
                    let kill = Self::collect_subtree(&s.doc, &roots);
                    s.doc.objects.retain(|o| !kill.contains(&o.id));
                    s.selected.clear();
                    s.commit(before);
                }
            }
            EditorAction::DuplicateSelected => {
                let roots = s.effective_selected_roots();
                if !roots.is_empty() {
                    let before = s.doc.clone();
                    let all = Self::collect_subtree(&s.doc, &roots);
                    let mut map = Vec::new();
                    for &old in &all {
                        map.push((old, s.doc.alloc_id()));
                    }
                    let lookup = |id: ObjId| map.iter().find(|(a, _)| *a == id).map(|(_, b)| *b);
                    let mut clones = Vec::new();
                    let mut new_roots = Vec::new();
                    for o in &s.doc.objects {
                        if let Some(new_id) = lookup(o.id) {
                            let mut c = o.clone();
                            c.id = new_id;
                            c.parent = o.parent.and_then(|p| lookup(p).or(Some(p)));
                            if roots.contains(&o.id) {
                                c.name = format!("{} copy", c.name);
                                c.transform.tx += 3.0;
                                c.transform.ty += 3.0;
                                new_roots.push(new_id);
                            }
                            clones.push(c);
                        }
                    }
                    s.doc.objects.extend(clones);
                    s.selected = new_roots;
                    s.commit(before);
                }
            }
            EditorAction::GroupSelected => {
                let raw = s.effective_selected_roots();
                let first_parent = raw
                    .first()
                    .and_then(|&id| s.doc.get(id).and_then(|o| o.parent));
                let same_parent = raw
                    .iter()
                    .all(|&id| s.doc.get(id).and_then(|o| o.parent) == first_parent);
                let (roots, common_parent) = if same_parent {
                    (raw, first_parent)
                } else {
                    (s.effective_transform_roots(), None)
                };
                if roots.len() >= 2 {
                    let before = s.doc.clone();
                    let gid = s.doc.alloc_id();
                    let min_order = roots
                        .iter()
                        .filter_map(|&id| s.doc.get(id).map(|o| o.order))
                        .min()
                        .unwrap_or(0);
                    s.doc.objects.push(SceneObject {
                        id: gid,
                        name: format!("Group {}", gid % 100),
                        parent: common_parent,
                        visible: true,
                        locked: false,
                        order: min_order,
                        transform: Transform2D::default(),
                        kind: ObjectKind::Group,
                        op: OpBinding::ByColor,
                        swatch_color: None,
                    });
                    for id in roots {
                        if let Some(o) = s.doc.get_mut(id) {
                            o.parent = Some(gid);
                        }
                    }
                    s.selected = vec![gid];
                    s.commit(before);
                }
            }
            EditorAction::UngroupSelected => {
                let mut groups: Vec<ObjId> = s
                    .selected
                    .iter()
                    .copied()
                    .filter(|&id| {
                        s.doc
                            .get(id)
                            .is_some_and(|o| matches!(o.kind, ObjectKind::Group))
                    })
                    .collect();
                if groups.is_empty() {
                    for &id in &s.selected {
                        if let Some(gid) = s.enclosing_group(id) {
                            if !groups.contains(&gid) {
                                groups.push(gid);
                            }
                        }
                    }
                }
                if !groups.is_empty() {
                    let before = s.doc.clone();
                    let mut freed = Vec::new();
                    for gid in &groups {
                        let Some(g) = s.doc.get(*gid).cloned() else {
                            continue;
                        };
                        let g_xf = g.transform;
                        for o in &mut s.doc.objects {
                            if o.parent == Some(*gid) {
                                o.parent = g.parent;
                                // Compose simple translation/scale/rotation cleanly.
                                let p = g_xf
                                    .to_affine()
                                    .apply(Point::new(o.transform.tx, o.transform.ty));
                                o.transform.tx = p.x;
                                o.transform.ty = p.y;
                                o.transform.rotation += g_xf.rotation;
                                o.transform.sx *= g_xf.sx;
                                o.transform.sy *= g_xf.sy;
                                freed.push(o.id);
                            }
                        }
                    }
                    s.doc.objects.retain(|o| !groups.contains(&o.id));
                    s.selected = freed;
                    s.commit(before);
                }
            }
            EditorAction::AlignSelected(kind) => {
                let roots: Vec<ObjId> = s
                    .effective_transform_roots()
                    .into_iter()
                    .filter(|&id| !s.doc.effective_locked(id))
                    .collect();
                if roots.is_empty() {
                    return Rc::new(s);
                }
                let before = s.doc.clone();
                let mut changed = false;
                if kind == AlignKind::FitField {
                    if let Some(all_b) = s.transform_bounds() {
                        let max_span = (FIELD_HALF_MM - 2.0) * 2.0;
                        let factor = (max_span / all_b.width().max(0.1))
                            .min(max_span / all_b.height().max(0.1))
                            .min(1.0);
                        let c = all_b.centre();
                        for &id in &roots {
                            if let Some(o) = s.doc.get_mut(id) {
                                o.transform.tx = (o.transform.tx - c.x) * factor;
                                o.transform.ty = (o.transform.ty - c.y) * factor;
                                o.transform.sx *= factor;
                                o.transform.sy *= factor;
                                changed = true;
                            }
                        }
                    }
                } else if kind == AlignKind::CenterField {
                    if let Some(all_b) = s.transform_bounds() {
                        let c = all_b.centre();
                        for &id in &roots {
                            if let Some(o) = s.doc.get_mut(id) {
                                o.transform.tx -= c.x;
                                o.transform.ty -= c.y;
                                changed = true;
                            }
                        }
                    }
                } else {
                    let target = if roots.len() == 1 {
                        Bounds {
                            min: Point::new(-FIELD_HALF_MM, -FIELD_HALF_MM),
                            max: Point::new(FIELD_HALF_MM, FIELD_HALF_MM),
                        }
                    } else {
                        match s.transform_bounds() {
                            Some(b) => b,
                            None => return Rc::new(s),
                        }
                    };
                    let tc = target.centre();
                    for &id in &roots {
                        if let Some(b) = s.doc.world_bounds(id) {
                            let c = b.centre();
                            let (dx, dy) = match kind {
                                AlignKind::Left => (target.min.x - b.min.x, 0.0),
                                AlignKind::CenterH => (tc.x - c.x, 0.0),
                                AlignKind::Right => (target.max.x - b.max.x, 0.0),
                                AlignKind::Top => (0.0, target.min.y - b.min.y),
                                AlignKind::CenterV => (0.0, tc.y - c.y),
                                AlignKind::Bottom => (0.0, target.max.y - b.max.y),
                                _ => (0.0, 0.0),
                            };
                            if let Some(o) = s.doc.get_mut(id) {
                                o.transform.tx += dx;
                                o.transform.ty += dy;
                                changed = true;
                            }
                        }
                    }
                }
                if changed {
                    s.commit(before);
                }
            }
            EditorAction::NudgeSelected(dx, dy) => {
                let roots: Vec<ObjId> = s
                    .effective_transform_roots()
                    .into_iter()
                    .filter(|&id| !s.doc.effective_locked(id))
                    .collect();
                if !roots.is_empty() {
                    let before = s.doc.clone();
                    for id in roots {
                        if let Some(o) = s.doc.get_mut(id) {
                            o.transform.tx += dx;
                            o.transform.ty += dy;
                        }
                    }
                    s.commit(before);
                }
            }
            EditorAction::FlipSelected { horizontal } => {
                let roots: Vec<ObjId> = s
                    .effective_transform_roots()
                    .into_iter()
                    .filter(|&id| !s.doc.effective_locked(id))
                    .collect();
                if !roots.is_empty() {
                    if let Some(all_b) = s.transform_bounds() {
                        let c = all_b.centre();
                        let before = s.doc.clone();
                        for id in roots {
                            if let Some(o) = s.doc.get_mut(id) {
                                if horizontal {
                                    o.transform.sx = -o.transform.sx;
                                    o.transform.tx = 2.0 * c.x - o.transform.tx;
                                } else {
                                    o.transform.sy = -o.transform.sy;
                                    o.transform.ty = 2.0 * c.y - o.transform.ty;
                                }
                            }
                        }
                        s.commit(before);
                    }
                }
            }
            EditorAction::ToggleVisible(id) => {
                let before = s.doc.clone();
                if let Some(o) = s.doc.get_mut(id) {
                    o.visible = !o.visible;
                    s.commit(before);
                }
            }
            EditorAction::ToggleLocked(id) => {
                let before = s.doc.clone();
                if let Some(o) = s.doc.get_mut(id) {
                    o.locked = !o.locked;
                    s.commit(before);
                }
            }
            EditorAction::RenameObject(id, name) => {
                let before = s.doc.clone();
                if let Some(o) = s.doc.get_mut(id) {
                    o.name = name;
                    s.commit(before);
                }
            }
            EditorAction::MoveOrder { id, delta } => {
                if let Some(pos) = s.doc.objects.iter().position(|o| o.id == id) {
                    let target = (pos as isize + delta as isize)
                        .clamp(0, s.doc.objects.len().saturating_sub(1) as isize)
                        as usize;
                    if target != pos {
                        let before = s.doc.clone();
                        let item = s.doc.objects.remove(pos);
                        s.doc.objects.insert(target, item);
                        for (i, o) in s.doc.objects.iter_mut().enumerate() {
                            o.order = i as i32;
                        }
                        s.commit(before);
                    }
                }
            }
            EditorAction::AddPrimitive {
                shape,
                pos,
                name,
                swatch,
                op,
            } => {
                let before = s.doc.clone();
                let id = s.doc.alloc_id();
                let order = s.doc.objects.len() as i32;
                s.doc.objects.push(SceneObject {
                    id,
                    name,
                    parent: None,
                    visible: true,
                    locked: false,
                    order,
                    transform: Transform2D::translate(pos.x, pos.y),
                    kind: ObjectKind::Primitive(shape),
                    op,
                    swatch_color: Some(swatch),
                });
                s.selected = vec![id];
                s.active_rule = None;
                s.tool = Tool::Select;
                s.commit(before);
            }
            EditorAction::SetObjectOp(ids, binding) => {
                if !ids.is_empty() {
                    let before = s.doc.clone();
                    for id in ids {
                        if let Some(o) = s.doc.get_mut(id) {
                            o.op = binding;
                        }
                    }
                    s.commit(before);
                }
            }
            EditorAction::SetObjectSwatch(ids, swatch) => {
                if !ids.is_empty() {
                    let before = s.doc.clone();
                    for id in ids {
                        if let Some(o) = s.doc.get_mut(id) {
                            o.swatch_color = Some(swatch);
                        }
                    }
                    s.commit(before);
                }
            }
            EditorAction::SetObjectTransform(id, xf) => {
                let target = s.topmost_group_or_self(id);
                if !s.doc.effective_locked(target) {
                    let before = s.doc.clone();
                    if let Some(o) = s.doc.get_mut(target) {
                        o.transform = xf;
                        s.commit(before);
                    }
                }
            }
            EditorAction::UpdatePrimitive(id, shape) => {
                let before = s.doc.clone();
                if let Some(o) = s.doc.get_mut(id) {
                    o.kind = ObjectKind::Primitive(shape);
                    s.commit(before);
                }
            }
            EditorAction::SetRasterSize(id, w_mm, h_mm) => {
                let before = s.doc.clone();
                if let Some(o) = s.doc.get_mut(id) {
                    if let ObjectKind::Raster {
                        width_mm,
                        height_mm,
                        ..
                    } = &mut o.kind
                    {
                        *width_mm = w_mm.max(1.0);
                        *height_mm = h_mm.max(1.0);
                        s.commit(before);
                    }
                }
            }
            EditorAction::UpdateColorRule(rule) => {
                let before = s.doc.clone();
                if let Some(existing) = s.doc.color_rules.iter_mut().find(|r| r.id == rule.id) {
                    *existing = rule;
                    s.commit(before);
                }
            }
            EditorAction::AddColorRule(mut rule) => {
                let before = s.doc.clone();
                rule.id = s.doc.alloc_id();
                let id = rule.id;
                s.doc.color_rules.push(rule);
                s.active_rule = Some(id);
                s.selected.clear();
                s.commit(before);
            }
            EditorAction::DeleteColorRule(id) => {
                let before = s.doc.clone();
                s.doc.color_rules.retain(|r| r.id != id);
                if s.active_rule == Some(id) {
                    s.active_rule = None;
                }
                s.commit(before);
            }
            EditorAction::MoveRulePriority { id, delta } => {
                let before = s.doc.clone();
                if let Some(rule) = s.doc.color_rules.iter_mut().find(|r| r.id == id) {
                    rule.priority += delta;
                    s.doc.color_rules.sort_by_key(|r| (r.priority, r.id));
                    s.commit(before);
                }
            }
            EditorAction::SetDocName(name) => {
                let before = s.doc.clone();
                s.doc.name = name;
                s.commit(before);
            }
        }
        Rc::new(s)
    }
}

/// Helper for creating a quick custom `LaserOp` copy from an object's currently resolved op.
pub fn resolved_or_default(doc: &Document, id: ObjId) -> LaserOp {
    doc.resolve_op(id).map(|(_, op)| op).unwrap_or_default()
}

/// Builds a click callback that dispatches an [`EditorAction`].
pub fn on_act(
    editor: &UseReducerHandle<EditorState>,
    make: impl Fn() -> EditorAction + 'static,
) -> Callback<MouseEvent> {
    let d = editor.dispatcher();
    Callback::from(move |_: MouseEvent| d.dispatch(make()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_rect(state: Rc<EditorState>, x: f64, y: f64, name: &str) -> (Rc<EditorState>, ObjId) {
        let next = state.reduce(EditorAction::AddPrimitive {
            shape: PrimitiveShape::Rect {
                width: 10.0,
                height: 6.0,
                corner_radius: 0.0,
            },
            pos: Point::new(x, y),
            name: name.into(),
            swatch: Rgba::rgb(0, 0, 0),
            op: OpBinding::ByColor,
        });
        let id = next.selected[0];
        (next, id)
    }

    #[test]
    fn grouped_elements_move_rigidly_until_ungrouped() {
        let s = Rc::new(EditorState::default());
        let (s, a) = add_rect(s, -16.0, 12.0, "A");
        let (s, b) = add_rect(s, 8.0, 12.0, "B");
        let s = s.reduce(EditorAction::Select(vec![a, b]));
        let s = s.reduce(EditorAction::GroupSelected);
        let gid = s.selected[0];
        assert_eq!(s.topmost_group_or_self(a), gid);
        assert_eq!(s.topmost_group_or_self(b), gid);
        assert_eq!(s.enclosing_group(a), Some(gid));
        assert!(s.is_effectively_selected(a));
        assert!(s.is_effectively_selected(b));

        // Even if only child `a` is selected (e.g. from the Layers panel), nudging moves the group rigidly.
        let s = s.reduce(EditorAction::Select(vec![a]));
        assert_eq!(s.effective_transform_roots(), vec![gid]);
        assert!(s.can_ungroup());
        let a_before = s.doc.world_bounds(a).unwrap();
        let b_before = s.doc.world_bounds(b).unwrap();

        let s = s.reduce(EditorAction::NudgeSelected(4.0, -2.0));
        let a_after = s.doc.world_bounds(a).unwrap();
        let b_after = s.doc.world_bounds(b).unwrap();
        assert!((a_after.min.x - (a_before.min.x + 4.0)).abs() < 1e-6);
        assert!((a_after.min.y - (a_before.min.y - 2.0)).abs() < 1e-6);
        assert!((b_after.min.x - (b_before.min.x + 4.0)).abs() < 1e-6);
        assert!((b_after.min.y - (b_before.min.y - 2.0)).abs() < 1e-6);

        // Moving the group must not snap to its own children (shift slightly within tol=1.0).
        let g_bounds = s.doc.world_bounds(gid).unwrap();
        let shifted = Bounds {
            min: Point::new(g_bounds.min.x + 0.4, g_bounds.min.y + 0.4),
            max: Point::new(g_bounds.max.x + 0.4, g_bounds.max.y + 0.4),
        };
        let (sdx, sdy, guides) = s.compute_snap(&[gid], shifted, 1.0);
        assert_eq!(sdx, 0.0);
        assert_eq!(sdy, 0.0);
        assert!(guides.is_empty());

        // Ungrouping from child selection frees both items at their current world positions.
        let s = s.reduce(EditorAction::UngroupSelected);
        assert!(!s.can_ungroup());
        assert_eq!(s.topmost_group_or_self(a), a);
        assert_eq!(s.topmost_group_or_self(b), b);
        let a_ungrouped = s.doc.world_bounds(a).unwrap();
        let b_ungrouped = s.doc.world_bounds(b).unwrap();
        assert!((a_ungrouped.min.x - a_after.min.x).abs() < 1e-6);
        assert!((b_ungrouped.min.x - b_after.min.x).abs() < 1e-6);

        // Once ungrouped, nudging `a` moves ONLY `a`.
        let s = s.reduce(EditorAction::Select(vec![a]));
        let s = s.reduce(EditorAction::NudgeSelected(3.0, 0.0));
        let a_ind = s.doc.world_bounds(a).unwrap();
        let b_ind = s.doc.world_bounds(b).unwrap();
        assert!((a_ind.min.x - (a_ungrouped.min.x + 3.0)).abs() < 1e-6);
        assert!((b_ind.min.x - b_ungrouped.min.x).abs() < 1e-6);
    }

    #[test]
    fn frame_modes_cover_all_or_individual_printed_items() {
        let s = Rc::new(EditorState::default());
        let (s, a) = add_rect(s, -20.0, -10.0, "USB");
        let (s, b) = add_rect(s, 8.0, 6.0, "OUT");
        let (s, hidden) = add_rect(s, -30.0, 20.0, "Hidden");
        let (s, ref_box) = add_rect(s, -32.0, -32.0, "Reference");
        let s = s.reduce(EditorAction::ToggleVisible(hidden));
        let s = s.reduce(EditorAction::SetObjectOp(
            vec![ref_box],
            OpBinding::Custom(LaserOp::reference()),
        ));
        // Even with only one item selected, both frame modes cover all printed items.
        let s = s.reduce(EditorAction::Select(vec![a]));

        let one = s.frame_polygons(None);
        assert_eq!(one.len(), 1);
        let one_bounds = Bounds::of(one[0].iter().copied()).unwrap();
        assert!((one_bounds.min.x - (-20.0)).abs() < 1e-6);
        assert!((one_bounds.max.x - 18.0).abs() < 1e-6);
        assert!((one_bounds.min.y - (-10.0)).abs() < 1e-6);
        assert!((one_bounds.max.y - 12.0).abs() < 1e-6);

        let s = s.reduce(EditorAction::SetFrameMode(FrameMode::Individual));
        let many = s.frame_polygons(None);
        assert_eq!(many.len(), 2);
        let ba = Bounds::of(many[0].iter().copied()).unwrap();
        let bb = Bounds::of(many[1].iter().copied()).unwrap();
        assert!((ba.width() - 10.0).abs() < 1e-6);
        assert!((bb.width() - 10.0).abs() < 1e-6);
        assert_ne!(a, b);
    }
}
