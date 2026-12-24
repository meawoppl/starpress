# Simulated workbench camera

The scene uses only an in-memory SharedBench. Set the part pose with `set`, then call `render` for a 2028 × 1520 colour JPEG. A new scene starts with a clean part and bed and ignores earlier entries in the shared mark log. The constructor uses the current simulated door and pedal values, centre (0,0), angle zero and no hand. Do not hold the board mutex while calling the scene.

Each pose change first collects strokes accepted since the previous snapshot under the outgoing pose. New strokes also become visible on rendering or querying the mark lists. This models marks at simulated list acceptance time. The outline and holes use even-odd fill. A stroke crossing an edge is split into pieces. Face pieces stay in face millimetres and follow the part. Bed pieces stay fixed in galvo coordinates, including through holes. The simulation assumes coplanar surfaces.

- `marks_on_face()` and `marks_on_bed()` return copies of the deposited lines.
- `face_corners()` gives ground truth for simulated corner clicks.
- `new_blank()` replaces the part, retaining bed marks. `clear_marks()` clears both surfaces. Neither clears the board's append-only list history.
- Stickers use canonical tag36h11 bits with an added one-cell quiet zone. Their corners denote the outside edge of the black border.

The renderer uses a synthetic perspective camera, radial distortion, scale 1.05, a wood background, dark plastic, antialiasing, a blur kernel and sensor noise. Stroke colour and width are illustrative. No material or energy response is modeled.

Run `cargo test --release -p scene -- --nocapture --test-threads=1` for full JPEG tracking, grid and registration checks and a moving-part throughput measurement.
