# Starpress vision

The crate takes 8-bit luma at the original sensor resolution. Width, height and row stride are in bytes for this format. Padding is allowed. Coordinates start at the image edge, so pixel zero has centre (0.5, 0.5). Nothing in this crate opens hardware.

## Integration

1. Use `Calibration::default()` for the supplied affine seed at 2028 × 1520. Its zero inlier count means unmeasured. The fitted model has a projective map and one radial coefficient about (1014, 760). Serialize it with serde and associate it with the lens, work height, camera mount and image mode externally. Keep fits local to the region actually sampled.
2. `grid()` orders 80 solid disk centres by increasing galvo y and then x. Both coordinates range from −32 through +32 in steps of 8, omitting (+32,+32). Disk diameter is 1.6 mm. `find_dots` uses the pitch vectors and a missing corner to find grids displaced up to 108 pixels from the seed. It needs 68 of 80 dots and rejects ambiguous indexing and polarity. Use `find_dots_with` for a better seed. A detected disk in the omitted corner rejects the frame. Missing disks leave gaps in the correspondence list. Inspect inlier count, spatial coverage and held-out errors before replacing an existing map. `Calibration::fit` requires eight pairs and majority support. Check that projected coordinates are finite.
3. Reuse a processing thread for `detect` to amortize detector setup. The bundled C detector uses two workers. Normal tags have a dark border and bright quiet zone. Use `detect_inverted` for a bright border instead. The black square including its border is the measured tag size. An inch of backing paper need not be an inch of tag. Detections start with known=false. Set this from the active map in the application.
4. `learn` takes the four physical face corners in picture pixels clockwise from the face's own top left. `extend` uses known tags in the new view to add previously unseen IDs. Single-tag extension works but orientation errors accumulate away from the anchor. Prefer overlapping, widely separated anchors and recheck against the original map. Neither method writes a map to disk.
5. `track` needs a strict majority of unique matched tags in agreement, with a 0.4 mm per-tag corner RMS threshold. It fits scale and reports residuals in face mm. `Fit::scale` is galvo units per face mm. Use `Fit::to_galvo` and `Fit::to_face` to apply scale exactly once. The contained shared pose expects scaled face coordinates. Compare scale to a measured baseline for this plane. Sticker dimensions and face-corner clicks also affect scale.
6. `Motion::capture_reference` requires a known clear view. Call `update` with corresponding picture quadrilaterals in the same order. At least 60% of a 100 × 100 grid must be visible. The samples follow the part and compare with the preceding and reference patches. Each sample is an average over its cell and may take any value found among its neighbours in the other patch, so fine marks on a turning part do not count as changes. Median drift compensation and a small area allowance suppress exposure shifts and small moving bright spots. Scores divide changed samples by the common visible sample count. `set_region` names the cells the laser can reach, and `nearby` and `nearby_overlap` give the same scores for those alone, where a small object weighs more. `set_marks` leaves cells with new marks out of the comparison with the reference, and `accept_marks` takes only those cells into it. `visible_fraction` estimates current coverage and `reference_overlap` reports coverage shared with the reference, both relative to the full face. Newly visible regions without a reference cannot be checked for stationary obstructions. Prefer a full clear reference whenever possible. The reference is fixed until recaptured. Invalid data returns both scores at one and valid=false. A still obstruction present in the reference, an indistinguishable surface, or occlusion outside the polygon can escape detection. New artwork and shadows can also appear as obstruction. These are image-change scores, never a personnel safety signal.

## Reproduction

Run from the workspace with the bundled AprilTag build selected in .cargo/config.toml.

```sh
cargo test -p vision -- --nocapture
cargo clippy -p vision --all-targets -- -D warnings
cargo test -p vision --release --target aarch64-unknown-linux-gnu --no-run
```

The synthetic integration tests exercise 8 mm and 25.4 mm tags, rotation, blur, low contrast, noise, padded rows, both polarities, scale, corner ordering, outliers, partial views, stationary foreground and missing data. Run the resulting synthetic test executable on the Pi with `--nocapture --test-threads=1` for detection timings. The test does not include camera acquisition, video decode, concurrent services, or physical registration uncertainty.

## Registration away from the grid

The dots establish the galvo frame and scale. For a wide face, refine the same plane with repeated pictures of the rigid part. Collect about 8–12 views, distributing the tags across both sides of the image and at several heights in the picture. Include positive and negative in-plane turns of about 20–40 degrees. Keep the optical working distance unchanged. Use as many widely separated tags as practical. Avoid repeating the same narrow strip of the sensor.

`Calibration::adds_view(&views, &tags)` requires at least two distinct IDs. After the first view it needs two shared IDs with a saved view and at least 55 pixels RMS displacement from every comparable view. This is a novelty test. It cannot guarantee coverage or rule out a tilted part.

`Calibration::refine(&dots, &views)` uses at least three accepted views. In each overlapping view pair, the corresponding physical corners must be related by a rigid transform with no change of scale. A closed-form fit eliminates relative translation and rotation at each iteration. This avoids requiring a known sticker layout. The remaining nine parameters minimize both the grid projection errors and the discrepancies between overlapping corner sets. The returned RMS is for grid inliers only. Keep independent views for testing.

The release test in tests/registration.rs measures positions back in the 70 mm field from corners up to 162.6 mm from centre, at 0.08 pixel simulated coordinate noise. Over twelve trials, the largest error fell from 0.2194 mm to 0.0182 mm. This assumes a single fixed radial centre, one radial coefficient and rigid parts. Real lens distortion, warping, head height and sticker lift can introduce additional errors.
