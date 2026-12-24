use super::{HEIGHT, Placement, Point, Scene, TagPlacement, WIDTH, lerp};
use apriltag_sys as c;
use jpeg_encoder::{ColorType, Encoder};
use tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Transform};

type Rgba = [u8; 4];
fn paint([r, g, b, a]: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(r, g, b, a);
    p
}
fn fill(pix: &mut Pixmap, path: &Path, color: Rgba) {
    pix.fill_path(
        path,
        &paint(color),
        FillRule::EvenOdd,
        Transform::identity(),
        None,
    );
}
fn dot(pix: &mut Pixmap, pt: Point, r: f32, color: Rgba) {
    if let Some(path) = PathBuilder::from_circle(pt.x as f32, pt.y as f32, r) {
        fill(pix, &path, color)
    }
}
// Independent of the estimator, including the nominal affine constructor.
pub(super) fn camera(g: Point) -> Point {
    let z = 1. + 0.00032 * g.x - 0.00022 * g.y;
    let u = (106.03 + 0.3917 * g.x - 4.7737 * g.y) / z;
    let v = (-215.26 - 4.4121 * g.x - 0.4674 * g.y) / z;
    let s = 1. - 0.018 * (u * u + v * v) / 250000.;
    Point::new(1014. + u * s, 760. + v * s)
}
pub(super) fn bed() -> (Pixmap, Vec<i8>) {
    let mut bed = Pixmap::new(WIDTH as u32, HEIGHT as u32).unwrap();
    let mut noise = Vec::with_capacity(WIDTH * HEIGHT);
    let mut state = 89012_u32;
    for y in 0..HEIGHT {
        let plank = (y / 252) as f32;
        for x in 0..WIDTH {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = (state >> 28) as i8 - 8;
            noise.push(n / 2);
            let u = x as f32 * 0.009;
            let v =
                y as f32 * 0.3 + (u * 0.37 + plank).sin() * 2.3 + (x as f32 * 0.04).sin() * 0.25;
            let grain = 4. * v.sin()
                + 2.3 * (v * 2.13 + u * 0.2).sin()
                + 6. * (v * 0.17 + plank * 5.).sin();
            let light = if y % 252 < 2 {
                0.77
            } else {
                1.0 - 0.000000048 * ((x as f32 - 1050.).powi(2) + (y as f32 - 640.).powi(2))
            };
            let q = (193. + grain + plank.sin() * 9. + n as f32 * 0.38) * light;
            bed.data_mut()[(y * WIDTH + x) * 4..][..4].copy_from_slice(&[
                q as u8,
                (q * 0.85) as u8,
                (q * 0.65) as u8,
                255,
            ]);
        }
    }
    (bed, noise)
}
pub(super) struct Sticker {
    corners: [Point; 4],
    black: [[bool; 8]; 8],
}
impl Sticker {
    pub(super) fn new(t: TagPlacement) -> Option<Self> {
        // SAFETY: copy the family bitmap before releasing the C family.
        unsafe {
            let f = c::tag36h11_create();
            if f.is_null() {
                return None;
            }
            if t.id >= (*f).ncodes {
                c::tag36h11_destroy(f);
                return None;
            }
            let code = *(*f).codes.add(t.id as usize);
            let mut black = [[true; 8]; 8];
            for i in 0..36 {
                let x = *(*f).bit_x.add(i) as usize;
                let y = *(*f).bit_y.add(i) as usize;
                black[y][x] = code & (1 << (35 - i)) == 0;
            }
            c::tag36h11_destroy(f);
            Some(Self {
                corners: t.corners,
                black,
            })
        }
    }
    fn draw(&self, pix: &mut Pixmap, pose: Placement) {
        let [a, b, c, d] = self.corners;
        let at = |u: f64, v: f64| {
            camera(pose.galvo(lerp(lerp(a, b, u / 8.), lerp(d, c, u / 8.), v / 8.)))
        };
        let rect = |pb: &mut PathBuilder, x: f64, y: f64, size: f64| {
            let q = at(x, y);
            pb.move_to(q.x as f32, q.y as f32);
            for p in [at(x + size, y), at(x + size, y + size), at(x, y + size)] {
                pb.line_to(p.x as f32, p.y as f32)
            }
            pb.close();
        };
        let mut white = PathBuilder::new();
        rect(&mut white, -1., -1., 10.);
        if let Some(path) = white.finish() {
            fill(pix, &path, [238, 236, 228, 255])
        }
        let mut black = PathBuilder::new();
        for (y, row) in self.black.iter().enumerate() {
            for (x, &bit) in row.iter().enumerate() {
                if bit {
                    rect(&mut black, x as f64, y as f64, 1.)
                }
            }
        }
        if let Some(path) = black.finish() {
            fill(pix, &path, [18, 19, 20, 255])
        }
    }
}
fn plastic(pix: &mut Pixmap, scene: &Scene, pose: Placement) {
    let mut pb = PathBuilder::new();
    for ring in &scene.rings {
        let first = camera(pose.galvo(ring.points[0]));
        pb.move_to(first.x as f32, first.y as f32);
        for (a, b) in ring.edges() {
            let steps = (a.distance(b) / 4.).ceil().clamp(1., 1024.) as usize;
            for i in 1..=steps {
                let p = camera(pose.galvo(lerp(a, b, i as f64 / steps as f64)));
                pb.line_to(p.x as f32, p.y as f32);
            }
        }
        pb.close()
    }
    if let Some(path) = pb.finish() {
        for offset in [3., 7., 11.] {
            pix.fill_path(
                &path,
                &paint([31, 19, 14, 55]),
                FillRule::EvenOdd,
                Transform::from_translate(offset * 0.6, offset),
                None,
            );
        }
        fill(pix, &path, [43, 48, 53, 255]);
        pix.stroke_path(
            &path,
            &paint([83, 88, 90, 255]),
            &tiny_skia::Stroke {
                width: 1.6,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }
    for tag in &scene.stickers {
        tag.draw(pix, pose)
    }
}
fn marks(
    pix: &mut Pixmap,
    strokes: &[laser::records::Stroke],
    project: impl Fn(Point) -> Point,
    color: Rgba,
) {
    let mut path = PathBuilder::new();
    for line in strokes {
        let a = project(line.from);
        path.move_to(a.x as f32, a.y as f32);
        let n = (line.from.distance(line.to) / 5.).ceil().clamp(1., 512.) as usize;
        for i in 1..=n {
            let b = project(lerp(line.from, line.to, i as f64 / n as f64));
            path.line_to(b.x as f32, b.y as f32)
        }
    }
    if let Some(path) = path.finish() {
        pix.stroke_path(
            &path,
            &paint(color),
            &tiny_skia::Stroke {
                width: 0.85,
                line_cap: tiny_skia::LineCap::Round,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }
}
fn hand(pix: &mut Pixmap, centre: Point) {
    let x = centre.x.clamp(170., WIDTH as f64 - 200.) as f32;
    let y = centre.y.clamp(210., HEIGHT as f64 - 200.) as f32;
    let mut shape = PathBuilder::new();
    shape.move_to(120., -35.);
    shape.cubic_to(91., -55., 128., -141., 67., -165.);
    shape.cubic_to(29., -173., 68., -83., 16., -78.);
    for (i, tip) in [-190., -232., -209., -155.].into_iter().enumerate() {
        let y0 = -78. + i as f32 * 48.;
        shape.line_to(tip, y0);
        shape.cubic_to(tip - 36., y0, tip - 36., y0 + 44., tip, y0 + 44.);
        shape.line_to(-65. + i as f32 * 11., y0 + 44.);
    }
    shape.cubic_to(81., 159., 61., 89., 165., 111.);
    shape.line_to(2200., 480.);
    shape.line_to(2200., 226.);
    shape.close();
    let path = shape.finish().unwrap();
    for (dx, dy, col) in [(10., 18., [21, 13, 7, 90]), (0., 0., [198, 140, 105, 255])] {
        pix.fill_path(
            &path,
            &paint(col),
            FillRule::Winding,
            Transform::from_translate(x + dx, y + dy),
            None,
        )
    }
    for (i, tip) in [-190., -232., -209., -155.].into_iter().enumerate() {
        dot(
            pix,
            Point::new((x + tip) as f64, (y - 56. + i as f32 * 48.) as f64),
            15.,
            [234, 182, 151, 255],
        )
    }
}
// Small cross kernel, followed by a different noise phase each frame.
fn sensor(src: &[u8], noise: &[i8], phase: usize) -> Vec<u8> {
    let mut out = src.to_vec();
    let pitch = WIDTH * 4;
    for i in WIDTH..(HEIGHT - 1) * WIDTH {
        let n = noise[(i + phase) % noise.len()] as i32;
        for k in 4 * i..4 * i + 3 {
            let blurred = (4 * src[k] as i32
                + src[k - 4] as i32
                + src[k + 4] as i32
                + src[k - pitch] as i32
                + src[k + pitch] as i32
                + 4)
                / 8;
            out[k] = (blurred + n).clamp(0, 255) as u8;
        }
    }
    out
}
/// Where the red pointer is, and a glow that fades along the way it came.
fn pointer(pix: &mut Pixmap, trail: &[Point]) {
    for (i, w) in trail.windows(2).enumerate() {
        let (a, b) = (camera(w[0]), camera(w[1]));
        let mut path = PathBuilder::new();
        path.move_to(a.x as f32, a.y as f32);
        path.line_to(b.x as f32, b.y as f32);
        let Some(path) = path.finish() else { continue };
        let fresh = (i + 1) as f32 / trail.len() as f32;
        for (width, alpha) in [(7., 50.), (2.4, 190.)] {
            pix.stroke_path(
                &path,
                &paint([255, 20, 8, (alpha * fresh) as u8]),
                &tiny_skia::Stroke {
                    width,
                    line_cap: tiny_skia::LineCap::Round,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
    }
    if let Some(&here) = trail.last() {
        let p = camera(here);
        dot(pix, p, 7., [255, 12, 4, 81]);
        dot(pix, p, 3.5, [255, 7, 4, 255]);
        dot(pix, p, 1.4, [255, 169, 129, 255])
    }
}
pub(super) fn render(scene: &Scene, pose: Placement, trail: &[Point]) -> Vec<u8> {
    let mut pix = scene.wood.clone();
    marks(&mut pix, &scene.bed, camera, [49, 29, 19, 255]);
    plastic(&mut pix, scene, pose);
    marks(
        &mut pix,
        &scene.face,
        |p| camera(pose.galvo(p)),
        [220, 221, 218, 255],
    );
    pointer(&mut pix, trail);
    if scene.state.hand {
        hand(&mut pix, camera(scene.state.centre))
    }
    let rgba = sensor(pix.data(), &scene.noise, scene.frame.wrapping_mul(7933));
    let mut bytes = Vec::with_capacity(200000);
    Encoder::new(&mut bytes, 81)
        .encode(&rgba, WIDTH as u16, HEIGHT as u16, ColorType::Rgba)
        .unwrap();
    bytes
}
