use laser::link::{Inputs, Link};
use laser::records::{marking, moving, Group, List, Pen, Stroke};
use laser::run::{run, Ended, Mode, Next, Pedal, PedalEvent};
use laser::sim::{SharedBench, SimBoard, Trouble};
use laser::store::{Sequence, Store};
use laser::Fault;
use shared::Point;

const MARK: Mode = Mode::Mark { ignore_door: false };

struct Count(u8);
impl Sequence for Count {
    fn next(&mut self) -> Result<u8, Fault> {
        self.0 = self.0 % 15 + 1;
        Ok(self.0)
    }
}

fn job() -> Vec<Result<List, Fault>> {
    let strokes = (0..40)
        .map(|i| Stroke {
            from: Point::new(f64::from(i) * 0.1, 0.0),
            to: Point::new(f64::from(i) * 0.1, 2.0),
        })
        .collect();
    let pen = Pen {
        speed_mm_s: 600.0,
        khz: 25.0,
        q_us: 20.0,
    };
    marking(&[Group { pen, strokes }])
        .unwrap()
        .into_iter()
        .map(Ok)
        .collect()
}

fn go(bench: &SharedBench, mode: Mode) -> Result<Ended, Fault> {
    let mut link = Link::new(Box::new(SimBoard::new(bench.clone()))).unwrap();
    run(&mut link, job(), mode, &mut Count(3), |_| Ok(Next::Go))
}

#[test]
fn marks_everything_and_resets() {
    let bench = SharedBench::default();
    assert_eq!(go(&bench, MARK), Ok(Ended::Complete));
    let b = bench.lock();
    assert_eq!((b.lists, b.marks.len(), b.at_rest), (5, 40, true));
    let last = b.marks[39];
    assert!(last.from.distance(Point::new(3.9, 0.0)) < 0.002);
    assert!(last.to.distance(Point::new(3.9, 2.0)) < 0.002);
}

#[test]
fn every_trouble_stops_after_one_list_and_resets() {
    for trouble in [
        Trouble::Hang,
        Trouble::Paused,
        Trouble::Resend,
        Trouble::Unplugged,
        Trouble::HeadMoves,
    ] {
        let bench = SharedBench::default();
        bench.lock().trouble = Some(trouble);
        assert!(go(&bench, MARK).is_err(), "{trouble:?}");
        let b = bench.lock();
        assert_eq!((b.lists, b.at_rest), (1, true), "{trouble:?}");
    }
}

#[test]
fn open_door_or_held_pedal_never_starts() {
    for (door, pedal, mode, starts) in [
        (true, false, MARK, false),
        (false, true, MARK, false),
        (true, true, Mode::Mark { ignore_door: true }, false),
        (true, false, Mode::Mark { ignore_door: true }, true),
        (false, false, Mode::Mark { ignore_door: true }, true),
    ] {
        let bench = SharedBench::default();
        bench.lock().door_open = door;
        bench.lock().pedal_down = pedal;
        assert_eq!(go(&bench, mode).is_ok(), starts, "{door} {pedal} {mode:?}");
        assert_eq!(bench.lock().lists > 0, starts);
    }
}

#[test]
fn pedal_or_door_during_marking_stops_it() {
    for pedal in [true, false] {
        let bench = SharedBench::default();
        let mut link = Link::new(Box::new(SimBoard::new(bench.clone()))).unwrap();
        let mut seen = 0;
        let result = run(&mut link, job(), MARK, &mut Count(3), |_| {
            seen += 1;
            if seen == 12 {
                let mut b = bench.lock();
                b.pedal_down = pedal;
                b.door_open = !pedal;
            }
            Ok(Next::Go)
        });
        assert!(matches!(result, Err(Fault::Stopped(_))), "{result:?}");
        assert!(bench.lock().marks.len() < 40 && bench.lock().at_rest);
    }
}

#[test]
fn nothing_new_is_sent_on_hold() {
    for resumes in [true, false] {
        let bench = SharedBench::default();
        let mut link = Link::new(Box::new(SimBoard::new(bench.clone()))).unwrap();
        let (mut handed, mut at_hold, mut held) = (0, 0, 0);
        let handed_out = std::cell::Cell::new(0);
        let lists = job()
            .into_iter()
            .inspect(|_| handed_out.set(handed_out.get() + 1));
        let result = run(&mut link, lists, MARK, &mut Count(3), |_| {
            // From the middle of the second list on.
            if handed_out.get() < 2 || held > 200 && resumes {
                return Ok(Next::Go);
            }
            held += 1;
            handed = handed_out.get();
            if held == 1 {
                at_hold = bench.lock().marks.len();
            }
            if held > 200 && !resumes {
                return Err(Fault::Stopped("the test".into()));
            }
            Ok(Next::Hold)
        });
        let marks = bench.lock().marks.len();
        assert_eq!(handed, 2);
        assert!(bench.lock().at_rest);
        if resumes {
            assert_eq!((result, marks), (Ok(Ended::Complete), 40));
        } else {
            assert!(matches!(result, Err(Fault::Stopped(_))), "{result:?}");
            assert_eq!(marks, at_hold);
        }
    }
}

#[test]
fn pointer_ignores_door_and_ends_on_request() {
    let bench = SharedBench::default();
    bench.lock().door_open = true;
    let mut link = Link::new(Box::new(SimBoard::new(bench.clone()))).unwrap();
    let endless = std::iter::repeat_with(|| moving(&[(Point::new(5.0, 5.0), 10_000)], true));
    let mut seen = 0;
    let ended = run(&mut link, endless, Mode::Pointer, &mut Count(1), |_| {
        seen += 1;
        Ok(if seen > 20 { Next::End } else { Next::Go })
    });
    assert_eq!(ended, Ok(Ended::Early));
    assert!(bench.lock().marks.is_empty() && bench.lock().at_rest);
}

#[test]
fn store_is_exclusive_and_keeps_faults() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path()).unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!((s.next().unwrap(), s.next().unwrap()), (2, 3));
    s.begin("shot 1").unwrap();
    assert!(s.begin("shot 2").is_err());
    drop(s);
    let mut s = Store::open(dir.path()).unwrap();
    assert_eq!(s.pending().as_deref(), Some("shot 1"));
    s.settle().unwrap();
    assert_eq!(s.pending(), None);
    assert_eq!(s.next().unwrap(), 4);
}

#[test]
fn pedal_needs_a_release_before_the_first_press() {
    let read = |bits: &str| {
        let mut pedal = Pedal::default();
        bits.chars()
            .filter_map(|c| pedal.update(Inputs(if c == 'd' { 0xffff_fffc } else { 0xffff_fffd })))
            .collect::<Vec<_>>()
    };
    let click = [PedalEvent::Pressed, PedalEvent::Released];
    assert_eq!(read("uudduu"), click);
    // Held down from the start, then let go.
    assert_eq!(read("dddduuuu"), []);
    assert_eq!(read("dddduudduu"), click);
    // Single stray readings mean nothing.
    assert_eq!(read("uuduuuduu"), []);
    assert_eq!(read("uudduddduu"), click);
}

#[test]
fn a_controller_that_will_not_stop_is_a_lost_connection() {
    let bench = SharedBench::default();
    bench.lock().trouble = Some(Trouble::IgnoresReset);
    let result = go(&bench, MARK);
    assert!(matches!(result, Err(Fault::Usb(_))), "{result:?}");
}

#[test]
fn the_pointer_refuses_lists_that_could_mark() {
    let bench = SharedBench::default();
    let result = go(&bench, Mode::Pointer);
    assert!(matches!(result, Err(Fault::Check(_))), "{result:?}");
    assert_eq!(bench.lock().lists, 0);
}
