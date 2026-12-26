# Starpress

Browser-based laser marking laid out directly over the live calibrated camera feed for the **ComMarker Omni X** (12 W, 355 nm UV galvo). It runs on the Raspberry Pi inside the machine, renders an amber-eyewear-safe UI (zero blue), and requires the physical **foot pedal** to fire.

**Screenshots & Illustrated Tutorial:** <https://meawoppl.github.io/starpress/>

There are two workspace modes:

- **Studio** — a vector/raster layout editor overlaid on the live rectified camera feed. Import SVGs or images, draw shapes, text, and QR codes, configure laser operations per color/group/object, frame with the red pointer, and mark within the 69 × 69 mm field.
- **Shots** — marks artwork larger than the field across multiple shots, aligned via AprilTags stuck onto the workpiece. The page guides where to slide the part next so each logo, QR code, or line of text lands whole within one shot.

> **Status:** Studio is new and has only run in the simulator so far. Neither mode has marked with the live laser yet — always test new settings and cuts on scrap first.

---

## Setup

### 1. Local Development & Simulator (No Hardware Needed)

Prerequisites:
- Rust toolchain (`rustup`) with the WASM target
- `trunk` for building the Yew frontend

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk --locked

# Build the frontend first (the backend embeds frontend/dist at compile time)
(cd frontend && trunk build)

# Run the backend with the built-in hardware & camera simulator
cargo run -p backend -- --simulate
```

Open **http://localhost:3000** in your browser.

To bind to a custom address, port, or data directory:

```sh
HOST=127.0.0.1 PORT=3000 DATA_DIR=/tmp/starpress-sim cargo run -p backend -- --simulate
```

The simulator provides a virtual camera image, a draggable workpiece (flat scrap plate in Studio, AprilTag part in Shots), a simulated foot pedal, door interlock, head Z axis, and hand-intrusion toggle. By default simulated files live in `data/simulated`.

### 2. Running Checks & Tests

```sh
cargo fmt --all --check
(cd frontend && trunk build)
cargo clippy --workspace --all-targets --locked
cargo test --workspace --locked
```

*(Backend integration tests execute full simulated marking jobs in real time and take ~1 minute.)*

### 3. Deploying to the Raspberry Pi

Cross-compile and deploy to the Omni X Pi 4 (`aarch64` with Pi 4 Cortex-A72 flags preconfigured in `.cargo/config.toml`):

```sh
sudo apt install gcc-aarch64-linux-gnu
rustup target add aarch64-unknown-linux-gnu
scripts/deploy.sh omni-pi.local
```

This installs and starts `starpress.service` and takes over the laser and camera from the older preview services. Check logs with `journalctl -u starpress`.

By default `deploy/starpress.service` listens on localhost on the Pi. Access it via SSH port forwarding:

```sh
ssh -L 3000:localhost:3000 omni-pi.local
```

Or set `HOST=0.0.0.0` in `deploy/starpress.service` to expose it on a trusted local network.

---

## Usage

### Camera Calibration (Required First)

Both **Studio** and **Shots** need a calibrated camera-to-laser map.

1. Place flat scrap under the head at the working Z height.
2. Open **Calibrate** and arm the pedal for the dot grid.
3. Press and release the foot pedal once to mark 80 calibration dots.
4. Re-calibrate whenever you change the focal head height or move the camera.

The **Head Z** readout in the top bar, canvas HUD, and framing banner shows the live head height in millimetres and warns if Z has drifted from the calibrated height.

---

### Studio Mode

1. **Import or Draw**
   - Drag and drop **SVG**, **PNG**, or **JPEG** files directly onto the stage (or use the top toolbar).
   - Compound SVG paths (including outlined text counters/holes) render and hatch accurately using their winding rules (`nonzero` / `evenodd`).
   - Add parametric **Rectangles**, **Ellipses**, **Lines**, editable **Text** (built-in Hack vector font), or **QR Codes** from the left toolbar.

2. **Navigate the Viewport (Mouse & Laptop Trackpad)**
   - **Mouse:** Scroll wheel zooms toward the cursor; middle-drag, Space + drag, or the Hand tool (`H`) pans.
   - **Trackpad (MacBook / precision touchpads):** Two-finger scroll pans smoothly; two-finger pinch zooms toward the cursor.
   - Use the `Nav: Auto / Pad / Mouse` toggle in the bottom-left viewport bar if you prefer to force trackpad or mouse-wheel behavior, and `Fit` / `100%` / `0` to recenter the 69 × 69 mm field.

3. **Layers, Hover Highlight & Rigid Grouping**
   - Hovering over any row in the **Layers** panel highlights the corresponding object or group directly on the bed canvas.
   - Select multiple items and press **`Ctrl+G`** (`Cmd+G`) to group them into a **rigid group** — clicking or dragging any member selects and moves the entire group together.
   - **Double-click** a group on the stage (or select a child inside the Layers panel) to enter the group and edit individual members; press `Esc` or click outside to exit. Press **`Ctrl+Shift+G`** to ungroup.
   - Use visibility toggles, locks, layer reordering, and inline double-click renaming in the left dock.

4. **Configure Laser Operations**
   - **Color Rules** map stroke/fill colors to operations: **Fill** (hatch), **Contour** (outline), **Cut** (multi-pass with optional tabs & kerf), **Raster** (dithered scanlines), or **Reference** (shown on screen, never marked).
   - Individual objects or groups can override their color rule in the right **Inspector** panel.
   - Choose a **Material Preset** or generate a **Test Grid** to dial in power/frequency/speed on scrap. Untested presets and all cuts are clearly flagged.
   - Click **`▶ Sim`** in the bottom-left bar to scrub through the compiled toolpath and rapid jumps before framing.

5. **Red Pointer Framing (Two Modes)**
   - Click **Frame** (or press **`F`**) to trace the red alignment diode with the UV laser off.
   - Choose between two framing modes in the Inspector (you can switch live while framing is running):
     - **One Box** — traces a single bounding box enclosing all printed items (or the current selection).
     - **Each Item** — traces individual boxes around every printed item in sequence, blanking the red pointer during dark jumps between boxes.
   - Right-click the canvas for quick access to framing, grouping, alignment, and duplication.

6. **Arm & Mark**
   - Clamp your material securely, check that **Head Z** matches calibration, close the door, and clear your hands.
   - Click **Arm Pedal**, then press and release the physical foot pedal to fire.
   - Any document edit, mode switch, or completed run automatically disarms — every run requires a fresh arming.
   - *Note:* Studio does not track part movement after arming; clamp material firmly.

7. **Projects & Run History**
   - Save and reload named workspaces under **Projects** (saving over an existing name overwrites it; loading disarms and replaces the bed).
   - **History** records completed, stopped, and failed runs (`history.jsonl`). If the service dies mid-run, it is flagged as unfinished on next startup.

#### Studio Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `V` / `H` | Select tool / Hand (Pan) tool |
| `R` / `O` / `L` / `T` / `Q` | Rectangle / Ellipse / Line / Text / QR Code |
| `F` | Toggle Red Pointer Framing |
| `Ctrl+G` / `Ctrl+Shift+G` | Group / Ungroup |
| `Ctrl+Z` / `Ctrl+Shift+Z` | Undo / Redo (50 steps) |
| `Ctrl+D` | Duplicate selection |
| `Delete` / `Backspace` | Delete selection |
| `Arrow` / `Shift+Arrow` | Nudge 0.1 mm / 1.0 mm |
| `Space` + Drag | Temporary pan |
| `Esc` | Stop framing / exit group / clear selection |

#### Studio Rendering Notes

- Simple SVG `<text>` stays editable using the built-in Hack font — verify size and placement, or convert text to outlines in your design tool to preserve exact typography. Skewed text, text-on-path, and styled `<tspan>` runs are skipped with a warning.
- Gradients, dashed strokes, skewed images, and clipped/masked artwork are skipped with a warning. SVG opacity does not affect laser output.
- Phone JPEG EXIF orientation is normalized on import; JPEGs embedded inside SVGs are not rotated.
- Raster overscan is shown in preview only; the galvo mirrors do not travel it.

---

### Shots Mode (Multi-Shot AprilTag Workflow)

1. **Design** — Choose or upload an SVG sized in millimetres. The `engrave` group is marked; an optional `reference` group is displayed only. Colors in Shots SVGs are ignored (graphics mark white; loose pieces get consistent shades). See `designs/` for examples.
2. **Tags** — Place four or more `tag36h11` AprilTags around the artwork outside marked regions. Slide the part to several poses, then drag the four face corners into alignment on the camera view.
3. **Mark** — Clear the bed, arm the pedal, follow the on-screen guide arrow to position the part, let go, and press and release the pedal. Repeat until all shots are complete. Pressing the pedal again during a shot stops it immediately.

---

### Scriptable Star Marking API & Preview Port

Starpress exposes a scriptable HTTP API and zero-dependency Python SDK ([`scripts/starpress_api.py`](scripts/starpress_api.py)) that receive the live camera frame and optional workplace/workpiece alignment, stage parametric starfields or arbitrary SVGs, and render **exactly what will be applied on the next foot pedal push** on a dedicated preview port.

#### Start Starpress with a Dedicated Preview Port

```sh
# Built-in read-only preview port via CLI flag or PREVIEW_PORT env var
cargo run -p backend -- --simulate --preview-port 3001
```

Open **http://localhost:3001** (or **http://localhost:3000/preview**) for a live WebGL-rectified, zero-blue overlay of the compiled strokes, alignment axes, `69 × 69 mm` field, and armed/refusal status.

#### Python Script Hook (Receives Live Frame + Optional Alignment)

```python
from scripts.starpress_api import run_script_hook

def make_stars(frame_jpeg: bytes, alignment: dict | None, ctx: dict) -> dict:
    # Inspect frame_jpeg (raw JPEG bytes) and optional AprilTag/fixture alignment
    return {
        "name": "Constellation Plate",
        "preset": "cf-white",
        "alignment": {"tx_mm": 2.0, "ty_mm": -1.5, "rotation_deg": 15.0, "label": "Fixture A"},
        "stars": {
            "width_mm": 48.0,
            "height_mm": 36.0,
            "star_count": 36,
            "dot_count": 48,
            "seed": 42,
            "keepouts": [{"shape": "circle", "cx": 0.0, "cy": 0.0, "radius": 8.0}],
        },
    }

# Stages the mark and serves the live next-pedal-push preview on port 3001 (with Re-run button)
run_script_hook("http://127.0.0.1:3000", make_stars, preview_port=3001)
```

Or run directly from the CLI:

```sh
python3 scripts/starpress_api.py \
  --url http://127.0.0.1:3000 \
  --preview-port 3001 \
  --stars 36 --dots 48 --tx 2.0 --ty -1.5 --rot 15 \
  --keepout-circle 0,0,8
```

#### HTTP Endpoints

| Endpoint | Purpose |
| --- | --- |
| `GET /api/script/context` | Live frame metadata (`?include_frame=true` for base64 JPEG), active alignment, camera map, and `next_pedal` summary (`?include_preview=true` for compiled strokes) |
| `GET /api/script/frame.jpg` | Latest live camera frame (`image/jpeg`) |
| `POST /api/script/mark` | Stage parametric `stars`, `svg`, and/or `objects` with optional `alignment` (`tx_mm`, `ty_mm`, `rotation_deg`, `matrix`, `use_workpiece_pose`), `preset`/`op`, and optional `arm: true` (compiles synchronously) |
| `POST /api/script/arm` / `disarm` | Arm or disarm the **physical foot pedal** (HTTP can never fire UV without pedal consent) |
| `GET /preview` & `GET /api/script/preview.svg` | Live HTML+WebGL or standalone vector SVG preview of what will be marked on the next pedal push |
| `PREVIEW_PORT` / `--preview-port` | Dedicated read-only server serving `/` (live HTML), `/preview.svg`, `/frame.jpg`, and `/state.json` |

---

## Safety

This is a **12 W, 355 nm ultraviolet laser**. Camera supervision is an extra check, **not** a safety interlock — it cannot detect objects already resting on the workpiece before arming.

- **Enclosure & Eyewear:** Keep the door closed. Door override lasts for a single arming only, and everyone in the room must wear certified **355 nm laser safety eyewear**.
- **Physical Pedal Consent:** The browser can prepare, frame, arm, and stop. Only a full press-and-release of the physical foot pedal fires the laser, and only if every check remains ready throughout.
- **Automatic Interruption:** Firing halts immediately if anything enters the field, the camera feed drops, the door opens, Head Z moves, the pedal is pressed again, or (in Shots mode) the AprilTags move. No new list is emitted after a single bad frame.
- **Recovery:** After any fault or interruption, the machine stays locked out until an operator inspects it and acknowledges recovery.
- **Network & Supervision:** Anyone who can reach the web UI can arm the pedal — keep Starpress on a trusted network or behind SSH forwarding. Never leave the machine unattended; run fume extraction and keep a fire extinguisher at hand (multi-pass cuts can ignite material).

---

## Workspace Layout & Environment Variables

| Crate | Responsibility |
| --- | --- |
| `shared` | Wire protocol messages, document schema, camera model, and bed/galvo geometry |
| `art` | Shots SVG hatching/planning + `art::studio` SVG/raster import and toolpath compilation |
| `vision` | AprilTag detection, camera calibration, and intrusion/motion checks ([vision/README.md](vision/README.md)) |
| `laser` | Controller protocol, short dark-ended list framing, supervision, run records, and `SimBoard` |
| `scene` | Synthetic camera renderer for `--simulate` and automated tests |
| `backend` | Axum server, deterministic safety `Engine`, camera & laser threads, atomic JSON persistence |
| `frontend` | Yew + WASM + WebGL Studio & Shots web application |

State is stored in plain JSON/JSONL files (no database). See [docs/STUDIO_ARCHITECTURE.md](docs/STUDIO_ARCHITECTURE.md) for architectural details.

| Variable | Default | Purpose |
| --- | --- | --- |
| `HOST`, `PORT` | `0.0.0.0`, `3000` | Listen address and port |
| `PREVIEW_PORT` | *(unset)* | Optional dedicated read-only HTTP port rendering what will be applied on the next pedal push |
| `DATA_DIR` | `data` | Calibration, designs, active job, Studio `workspace.json`, `assets/`, `projects/`, `history.jsonl` |
| `STATE_DIR` | `/var/lib/omni-z` | Laser run records shared with `omni-z` tools |
