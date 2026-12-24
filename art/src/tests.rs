use crate::design::{Design, Error, SHOT_MM};
use crate::hatch::{fill, lines};
use crate::plan::plan;
use shared::{Point, ShotKind};

const FRONT: &str = include_str!("../../designs/SZ-A-0003-front-panel.svg");
const BACK: &str = include_str!("../../designs/SZ-A-0003-back-plate.svg");

fn wrap(body: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="80mm" viewBox="0 0 100 80">{body}</svg>"#
    )
}

fn all(d: &Design) -> Vec<usize> {
    (0..d.items.len()).collect()
}

#[test]
fn front_is_six_star_shots() {
    let d = Design::parse("front", FRONT).unwrap();
    assert!((d.width - 187.11).abs() < 0.01 && (d.height - 111.2).abs() < 0.01);
    assert!(d.items.len() > 2000, "{}", d.items.len());
    assert!(d.items.iter().all(|i| i.kind == ShotKind::Sprinkle));
    let shots = plan(&d.items, &all(&d));
    assert_eq!(shots.len(), 6);
    let mut seen: Vec<usize> = shots.iter().flat_map(|s| s.items.clone()).collect();
    seen.sort();
    assert_eq!(seen, all(&d));
    assert!(shots
        .iter()
        .all(|s| s.bounds.width() < 69.0 && s.bounds.height() < 69.0));
}

#[test]
fn back_keeps_graphics_whole() {
    let d = Design::parse("back", BACK).unwrap();
    let shots = plan(&d.items, &all(&d));
    assert!(d.items.iter().all(|i| i.kind == ShotKind::Graphic));
    let wide: Vec<_> = shots
        .iter()
        .filter(|s| s.bounds.width() > SHOT_MM)
        .collect();
    assert!(wide.len() == 1 && wide[0].items.len() == 1);
    let logo = &d.items[wide[0].items[0]];
    assert_eq!(logo.shapes.len(), 4, "three stars and the name together");
    assert_eq!(shots.len(), 5);
    // The code and its caption are one graphic.
    let qr = d
        .items
        .iter()
        .find(|i| i.bounds.contains(Point::new(132.0, 59.0)))
        .unwrap();
    assert!(qr.bounds.width() > 20.0 && qr.shapes.len() == 2);
}

#[test]
fn lines_respect_holes_and_fill_rule() {
    let ring = "M10 10H30V30H10ZM15 15H25V25H15Z";
    for (rule, expected) in [("evenodd", 20.0 * 20.0 - 100.0), ("nonzero", 400.0)] {
        let svg = wrap(&format!(
            r#"<g id="engrave"><path fill-rule="{rule}" d="{ring}"/></g>"#
        ));
        let d = Design::parse("x", &svg).unwrap();
        let area: f64 = lines(&d.items[0])
            .iter()
            .map(|s| s.from.distance(s.to) * 0.1)
            .sum();
        assert!((area - expected).abs() < 4.0, "{rule} {area}");
    }
}

#[test]
fn transforms_and_units_apply() {
    let svg = wrap(
        r#"<g id="engrave"><path transform="translate(50 40) scale(2)" d="M0 0H5V3H0Z"/></g>"#,
    );
    let b = Design::parse("x", &svg).unwrap().items[0].bounds;
    assert!((b.min.x - 50.0).abs() < 1e-3 && (b.max.y - 46.0).abs() < 1e-3);
}

#[test]
fn big_patterns_are_cut_but_big_graphics_refused() {
    let big = r#"<path d="M1 1H99V79H1Z"/>"#;
    let d = Design::parse("x", &wrap(&format!(r#"<g id="pattern">{big}</g>"#))).unwrap();
    assert!(d.items.len() > 4);
    let area: f64 = d
        .items
        .iter()
        .flat_map(lines)
        .map(|s| s.from.distance(s.to) * 0.1)
        .sum();
    assert!((area - 98.0 * 78.0).abs() < 40.0, "{area}");
    let refused = Design::parse("x", &wrap(&format!(r#"<g id="engrave">{big}</g>"#)));
    assert!(matches!(refused, Err(Error::TooBig(..))));
    assert!(matches!(Design::parse("x", &wrap("")), Err(Error::Empty)));
}

#[test]
fn filling_covers_each_chosen_item_once() {
    let d = Design::parse("front", FRONT).unwrap();
    let shot = &plan(&d.items, &all(&d))[0];
    let work = fill(&d.items, &shot.items);
    assert!(work.len() == 4);
    let mut seen: Vec<usize> = work
        .iter()
        .flat_map(|w| w.items.iter().map(|i| i.0))
        .collect();
    seen.sort();
    let mut expected = shot.items.clone();
    expected.sort();
    assert_eq!(seen, expected);
}

#[test]
fn text_blocks_are_filled_row_by_row() {
    let d = Design::parse("back", BACK).unwrap();
    for item in &d.items {
        let lines = lines(item);
        let jumps: f64 = lines.windows(2).map(|w| w[0].to.distance(w[1].from)).sum();
        let each = jumps / lines.len() as f64;
        assert!(each < 6.0, "{each} mm per line in {:?}", item.bounds);
    }
}
