//! Turns video frames into what the engine needs to know.

use crate::camera::Frame;
use crate::engine::{self, Engine, Sight, Wanted, CLEAR_VIEW_FOR, LAG};
use crate::geometry::{in_field, on_field, watched_field};
use crate::lock;
use shared::Point;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::runtime::Handle;
use tokio::sync::watch;
use vision::{Cells, Motion};
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

/// Grid-cell halo (~4 mm on the 69 mm field) masked around the active red framing pointer so
/// sweeping pointer glare and bloom never trigger false motion or obstruction stalls.
const POINTER_MASK_RADIUS: i64 = 6;

struct Luma {
    pixels: Vec<u8>,
    w: usize,
    h: usize,
}

fn decode(jpeg: &[u8]) -> Option<Luma> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let pixels = decoder.decode().ok()?;
    let (w, h) = decoder.dimensions()?;
    Some(Luma { pixels, w, h })
}

fn closed_segments(
    outlines: &[Vec<Point>],
    map_pt: impl Fn(Point) -> Point,
) -> Vec<(Point, Point)> {
    let mut segs = Vec::new();
    for poly in outlines {
        if poly.len() < 2 {
            continue;
        }
        for i in 0..poly.len() {
            let a = map_pt(poly[i]);
            let b = map_pt(poly[(i + 1) % poly.len()]);
            segs.push((a, b));
        }
    }
    segs
}

fn see(engine: &Mutex<Engine>, motion: &mut Motion, luma: &Luma, at: Instant) -> Sight {
    let Luma { pixels, w, h } = luma;
    let (w, h) = (*w, *h);
    let (epoch, camera, tags, face, wanted, field, marks, pointer) = {
        let e = lock(engine);
        let job = e.job.as_ref();
        (
            e.epoch(),
            e.camera.clone(),
            job.map(|j| j.saved.tags.clone()),
            job.map(|j| j.face()),
            e.wants_reference(),
            e.watches_field(),
            e.marks(),
            e.pointer_outlines(at),
        )
    };
    let mut seen = vision::detect(pixels, w, h, w);
    if let Some(map) = &tags {
        for tag in &mut seen {
            tag.known = map.tags.iter().any(|t| t.id == tag.id);
        }
    }
    let fit = camera
        .as_ref()
        .zip(tags)
        .and_then(|(c, map)| vision::track(&seen, &map, &c.map));
    let map = camera.map(|c| c.map).unwrap_or_default();
    let mut region = None;
    let mut ignore = None;
    let watched: Option<[Point; 4]> = if field {
        if !pointer.is_empty() {
            let segs = closed_segments(&pointer, on_field);
            if !segs.is_empty() {
                let mut cells = Cells::default();
                cells.add_wide(&segs, POINTER_MASK_RADIUS);
                ignore = Some(cells);
            }
        }
        Some(watched_field().map(|p| map.to_picture(p)))
    } else {
        fit.zip(face).map(|(fit, face)| {
            let size = face[2];
            region = Some(Cells::of(|p| {
                in_field(fit.to_galvo(Point::new(p.x * size.x, p.y * size.y)))
            }));
            if !pointer.is_empty() && size.x > 0.0 && size.y > 0.0 {
                let segs = closed_segments(&pointer, |g| {
                    let p = fit.to_face(g);
                    Point::new(p.x / size.x, p.y / size.y)
                });
                if !segs.is_empty() {
                    let mut cells = Cells::default();
                    cells.add_wide(&segs, POINTER_MASK_RADIUS);
                    ignore = Some(cells);
                }
            }
            face.map(|p| map.to_picture(fit.to_galvo(p)))
        })
    };
    motion.set_region(region);
    motion.set_ignore(ignore);
    let mut activity = None;
    let mut is_reference = false;
    if let Some(quad) = watched {
        motion.set_marks(marks);
        if let Some(Wanted::Now(armed)) = wanted {
            if (armed + LAG..armed + CLEAR_VIEW_FOR).contains(&at)
                && motion.capture_reference(pixels, w, h, w, &quad)
            {
                is_reference = true;
            }
        }
        let now = motion.update(pixels, w, h, w, &quad);
        activity = Some(now);
        if let Some(Wanted::Marks(ended)) = wanted {
            let clear = at > ended + LAG && engine::spotless(now);
            if clear {
                motion.accept_marks();
                is_reference = true;
            }
        }
        tracing::debug!(?activity, is_reference);
    }
    Sight {
        at,
        epoch,
        is_reference,
        picture: (w as u32, h as u32),
        tags: seen,
        fit,
        activity,
    }
}

pub fn run(
    engine: Arc<Mutex<Engine>>,
    mut frames: watch::Receiver<Option<Arc<Frame>>>,
    on: Handle,
) {
    let mut motion = Motion::default();
    let mut last = Instant::now();
    let mut fps = 0.0f32;
    while on.block_on(frames.changed()).is_ok() {
        let Some(frame) = frames.borrow_and_update().clone() else {
            continue;
        };
        let Some(luma) = decode(&frame.jpeg) else {
            tracing::warn!("undecodable video frame");
            continue;
        };
        let sight = see(&engine, &mut motion, &luma, frame.at);
        let gap = last.elapsed().as_secs_f32().max(1e-3);
        last = Instant::now();
        fps += (1.0 / gap - fps) * 0.1;
        let (marking, measuring, seed) = {
            let mut e = lock(&engine);
            e.saw(sight, fps, Instant::now());
            let seed = e.camera.as_ref().map(|c| c.map.clone());
            (e.marking_dots(), e.measuring(), seed.unwrap_or_default())
        };
        let Luma { pixels, w, h } = &luma;
        if marking {
            let blobs = vision::find_blobs(pixels, *w, *h, *w, &seed);
            lock(&engine).glimpsed(blobs, frame.at);
        } else if measuring {
            let dots = vision::find_dots_with(pixels, *w, *h, *w, &seed);
            lock(&engine).measured(&dots, frame.at, Instant::now());
        }
    }
}
