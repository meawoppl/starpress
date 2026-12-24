//! Compares every record with bytes captured from the vendor-verified Python driver.

use laser::link::wrap;
use laser::records::*;
use serde_json::Value;
use shared::Point;

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn golden() -> Value {
    serde_json::from_str(include_str!("data/studio-records.json")).unwrap()
}

fn groups(v: &Value) -> Vec<Group> {
    let n = |v: &Value| v.as_f64().unwrap();
    v["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| Group {
            pen: Pen {
                speed_mm_s: n(&g["speed"]),
                khz: n(&g["khz"]),
                q_us: n(&g["q_us"]),
            },
            strokes: g["strokes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| Stroke {
                    from: Point::new(n(&s[0]), n(&s[1])),
                    to: Point::new(n(&s[2]), n(&s[3])),
                })
                .collect(),
        })
        .collect()
}

#[test]
fn records_match() {
    let g = golden();
    for (name, ours) in [
        ("red_on", red(true)),
        ("red_off", red(false)),
        ("lens", lens()),
        ("preion", preionisation_off()),
        ("mo_on", laser_gate(true)),
        ("mo_off", laser_gate(false)),
        ("light_delay", light_delay()),
        ("da_off", analogue_off()),
        ("delay_1", delay(1)),
        ("pwm_25_20", pulse(25.0, 20.0).unwrap()),
        ("pwm_20_10", pulse(20.0, 10.0).unwrap()),
        ("pwm_30_25", pulse(30.0, 25.0).unwrap()),
        (
            "mark",
            point(0x245, Point::new(-12.345, 34.9), 1234, 100).unwrap(),
        ),
        (
            "travel",
            point(0x241, Point::new(0.5, -35.0), 77, 300).unwrap(),
        ),
        ("frame", wrap(&[red(false), delay(1)].concat(), 7)),
    ] {
        assert_eq!(hex(&ours), g["records"][name].as_str().unwrap(), "{name}");
    }
}

#[test]
fn lists_match() {
    let g = golden();
    let ours = marking(&groups(&g)).unwrap();
    let theirs = g["fire"].as_array().unwrap();
    assert_eq!(ours.len(), theirs.len());
    for (a, b) in ours.iter().zip(theirs) {
        assert_eq!(hex(&a.body), b[0].as_str().unwrap());
        assert!((a.seconds - b[1].as_f64().unwrap()).abs() < 1e-9);
    }
    assert_eq!(ours.last().map(|l| l.finished), Some(13));
    let steps = [
        (Point::new(1.0, 2.0), 50_000),
        (Point::new(-3.5, 4.0), 1000),
    ];
    let ours = moving(&steps, true).unwrap();
    assert_eq!(hex(&ours.body), g["pointer"][0].as_str().unwrap());
}

#[test]
fn long_and_slow_lines_are_split_and_join_up() {
    let group = Group {
        pen: Pen {
            speed_mm_s: 100.0,
            khz: 20.0,
            q_us: 20.0,
        },
        strokes: vec![Stroke {
            from: Point::new(-34.0, 1.0),
            to: Point::new(34.0, -1.0),
        }],
    };
    let mut at = Point::default();
    let mut pieces = Vec::new();
    for list in marking(&[group]).unwrap() {
        assert!(list.body.len() <= 500 && list.seconds <= 0.25);
        for (op, data) in parse(&list.body) {
            if op == 0x241 || op == 0x245 {
                let to = target(data);
                if op == 0x245 {
                    pieces.push((at, to));
                }
                at = to;
            }
        }
    }
    assert!((pieces[0].0.x + 34.0).abs() < 0.002);
    assert!((pieces.last().unwrap().1.x - 34.0).abs() < 0.002);
    assert!(pieces.windows(2).all(|w| w[0].1 == w[1].0));
}

#[test]
fn jumps_reach_corner_to_corner() {
    let corner = |s: f64| Point::new(34.9 * s, 34.9 * s);
    let strokes = (0..20)
        .map(|i| {
            let from = corner(if i % 2 == 0 { 1.0 } else { -1.0 });
            let to = Point::new(from.x, from.y * 0.9);
            Stroke { from, to }
        })
        .collect();
    let pen = Pen {
        speed_mm_s: 600.0,
        khz: 25.0,
        q_us: 20.0,
    };
    let lists = marking(&[Group { pen, strokes }]).unwrap();
    let count = |op| {
        let all = lists.iter().flat_map(|l| parse(&l.body));
        all.filter(|r| r.0 == op).count()
    };
    assert_eq!(count(0x245), 20);
    // One jump to each line, 19 of them in two legs, and one home.
    assert_eq!(count(0x241), 20 + 19 + 1);
}

#[test]
fn every_marking_list_starts_and_ends_dark() {
    for list in marking(&groups(&golden())).unwrap() {
        let mut lit = false;
        for (op, data) in parse(&list.body) {
            match op {
                0x210 => lit = data[0] == 1,
                0x245 => assert!(lit),
                _ => {}
            }
        }
        assert!(!lit);
    }
}

#[test]
fn refuses_unsafe_values() {
    assert!(point(0x245, Point::new(35.1, 0.0), 10, 0).is_err());
    assert!(point(0x245, Point::new(f64::NAN, 0.0), 10, 0).is_err());
    assert!(pulse(25.0, 40.0).is_err());
    assert!(pulse(10.0, 20.0).is_err());
}
