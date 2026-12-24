use crate::Frame;
use apriltag_sys as c;
use shared::{Point, TagSeen};
use std::cell::RefCell;

// A detector owns its decode table and two worker threads. Thread-local
// storage avoids both per-frame allocation of the table and shared C state.
struct Detector {
    scratch: Vec<u8>,
    detector: *mut c::apriltag_detector_t,
    family: *mut c::apriltag_family_t,
}
impl Detector {
    fn new() -> Self {
        // SAFETY: fresh matching detector/family. Never shared across threads.
        unsafe {
            let detector = c::apriltag_detector_create();
            let family = c::tag36h11_create();
            assert!(!detector.is_null() && !family.is_null());
            c::apriltag_detector_add_family_bits(detector, family, 1);
            (*detector).nthreads = 2;
            (*detector).quad_decimate = 2.;
            (*detector).qtp.min_white_black_diff = 10;
            (*detector).refine_edges = true;
            Self {
                detector,
                family,
                scratch: vec![],
            }
        }
    }
    fn run(&mut self, frame: Frame, invert: bool) -> Vec<TagSeen> {
        let mut tags = Vec::new();
        self.scratch.resize(frame.w * frame.h, 0);
        for (out, row) in self
            .scratch
            .chunks_exact_mut(frame.w)
            .zip(frame.data.chunks(frame.stride))
        {
            if invert {
                for (a, b) in out.iter_mut().zip(row) {
                    *a = 255 - *b
                }
            } else {
                out.copy_from_slice(&row[..frame.w])
            }
        }
        let mut im = c::image_u8 {
            width: frame.w as i32,
            height: frame.h as i32,
            stride: frame.w as i32,
            buf: self.scratch.as_mut_ptr(),
        };
        // SAFETY: scratch is a full mutable frame and lives for the whole
        // synchronous call. The detector is exclusively borrowed.
        unsafe {
            let result = c::apriltag_detector_detect(self.detector, &mut im);
            if result.is_null() {
                return tags;
            }
            // zarray stores detection pointers by value. Copy out only the public fields.
            for i in 0..(*result).size as usize {
                let d = &**(*result).data.cast::<*mut c::apriltag_detection_t>().add(i);
                if d.decision_margin < 5. || d.hamming > 1 {
                    continue;
                }
                let corners = [3, 2, 1, 0].map(|j| Point::new(d.p[j][0], d.p[j][1]));
                tags.push(TagSeen {
                    id: d.id as u32,
                    corners,
                    known: false,
                });
            }
            c::apriltag_detections_destroy(result);
        }
        tags.sort_by_key(|t| t.id);
        tags
    }
}
impl Drop for Detector {
    fn drop(&mut self) {
        // SAFETY: detector must release the family's decode table first.
        unsafe {
            c::apriltag_detector_destroy(self.detector);
            c::tag36h11_destroy(self.family)
        }
    }
}
thread_local! {static DETECTOR:RefCell<Detector>=RefCell::new(Detector::new());}
/// Standard tag36h11, including light engravings where the white quiet
/// zone and white cells are marked on a dark background.
pub fn detect(luma: &[u8], w: usize, h: usize, stride: usize) -> Vec<TagSeen> {
    Frame::new(luma, w, h, stride).map_or_else(Vec::new, |f| {
        DETECTOR.with(|d| d.borrow_mut().run(f, false))
    })
}
/// Negative print with a bright outer tag border and a dark quiet zone.
pub fn detect_inverted(luma: &[u8], w: usize, h: usize, stride: usize) -> Vec<TagSeen> {
    Frame::new(luma, w, h, stride)
        .map_or_else(Vec::new, |f| DETECTOR.with(|d| d.borrow_mut().run(f, true)))
}
