# CLAUDE.md

Read README.md first, above all the part about safety.

## Rules for the laser

- `backend/src/engine.rs` makes every decision about firing and has no hardware or threads in
  it. Test changes there frame by frame in `engine_tests.rs`.
- Consent is one pedal press that starts and ends while Ready. In Shots it freezes the pose, the
  pieces and the head height, in Studio the very toolpath and the head height. Anything that
  changes before the first light cancels it.
- Lists are at most 500 bytes, 8 separate lines and 250 ms, begin and end dark, and are never
  sent twice. A chained polyline counts as one line. `laser::run` asks its caller before each
  list: go, hold or end.
- `marking_studio` gives the same bytes as `marking` for discrete lines, and a test holds it to
  that. Those layouts match the vendor's. Chained MARK records have only run on `SimBoard`.
- The laser-on delay (record 0x208) has no known encoding. Values other than zero are refused.
- A run is recorded on disk before the laser starts, and settled only after the job is saved.
- Never run anything but `--simulate` without the operator at the machine.

## Studio

- `backend/src/studio.rs` compiles and saves on threads of its own. Nothing slow may hold the
  engine, or the vision thread waits and the laser stops. Lists are built before arming, so
  nothing is left to compute after the pedal.
- The backend owns `doc.version`. It keeps the browser's number if that is higher than its own,
  and otherwise takes the next one. Only a toolpath of exactly the current version can be armed.
- Any edit, change of mode or framing request disarms. An edit is refused while marking, and
  the real document goes out again with the same version.
- Documents from browsers and from disk go through `studio::sound`. A group inside itself would
  never end.
- Code that works on uploads runs in `studio::contained`. Any other panic ends the service.
- Assets are named after their bytes and never deleted, since undo may bring them back.
- An imported JPEG's orientation becomes the object's transform, and the tag in the stored copy
  is reset to 1. Otherwise the browser would turn it a second time.
- The engine only queues run records. The thread that saves the workspace writes them to
  `history.jsonl`, so the laser never waits for the disk.
- Project names go through `files::is_plain` before they become a path.
- JSON can change the last digit of a coordinate. Do not compare documents exactly after a
  round trip.

## Coordinates

- Bed, for Studio: mm from the centre of the field, x right and y down in the picture. Convert
  with `bed_to_galvo` and `galvo_to_bed`.
- Face, for Shots: mm from the top left of the artwork, y down.
- Laser: mm from the centre of the field. In the picture, up is +x and left is +y, so the axes
  are mirrored. A square that is clockwise in the picture is `[a, d, c, b]`.
- Picture: pixels of the 2028 × 1520 frame. The first pixel's centre is (0.5, 0.5).

## Building

- `trunk build` comes before the backend, which embeds `frontend/dist`. `backend/build.rs`
  notices a changed frontend.
- Vision, scene and dependencies are optimised even in dev builds. Decoding and tag detection
  are too slow otherwise.
- AprilTag is built from bundled C code, see `.cargo/config.toml`.
- The Pi 4 has no AES or SHA instructions. Without the flags in `.cargo/config.toml` the
  program dies there with an illegal instruction.
- memory-serve 0.6 and ws-bridge need axum 0.7.
- Checks: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets`,
  `cargo test --workspace`. The backend tests play whole jobs in real time and take a minute.

## The page

- No blue anywhere. Amber 355 nm eyewear blocks it.
- One big sign says what to do now. It has to be readable from the machine.
