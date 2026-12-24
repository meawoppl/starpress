use super::{geometry::MAX_SEGMENTS, AssetLookup, CompiledPass};
use shared::{Affine2D, DitherMode, ObjectKind, Point, RasterParams, SceneObject};
use std::io::Cursor;
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

const MAX_PIXELS: usize = 16_777_216;
struct Image {
    w: usize,
    h: usize,
    pixels: Vec<(u8, u8)>,
}
fn decode(bytes: &[u8]) -> Result<Image, String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let (w, h) = (reader.info().width as usize, reader.info().height as usize);
        if w.saturating_mul(h) > MAX_PIXELS || reader.info().animation_control.is_some() {
            return Err("Use a static PNG up to 16 megapixels".into());
        }
        let mut buf = vec![0; reader.output_buffer_size().ok_or("PNG too large")?];
        let out = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
        let channels = out.color_type.samples();
        let pixels = buf[..out.buffer_size()]
            .chunks_exact(channels)
            .map(|px| {
                let luma = if channels <= 2 {
                    px[0]
                } else {
                    ((54 * u32::from(px[0]) + 183 * u32::from(px[1]) + 19 * u32::from(px[2]) + 128)
                        >> 8) as u8
                };
                (
                    luma,
                    if channels % 2 == 0 {
                        px[channels - 1]
                    } else {
                        255
                    },
                )
            })
            .collect();
        Ok(Image { w, h, pixels })
    } else if bytes.starts_with(&[255, 216]) {
        let opts = DecoderOptions::default()
            .set_max_width(16384)
            .set_max_height(16384)
            .jpeg_set_out_colorspace(ColorSpace::Luma);
        let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
        decoder.decode_headers().map_err(|e| e.to_string())?;
        let (w, h) = decoder.dimensions().ok_or("JPEG size missing")?;
        if w.saturating_mul(h) > MAX_PIXELS {
            return Err("JPEG exceeds 16 megapixels".into());
        }
        let data = decoder.decode().map_err(|e| e.to_string())?;
        if data.len() != w * h {
            return Err("Unsupported JPEG color space".into());
        }
        Ok(Image {
            w,
            h,
            pixels: data.into_iter().map(|v| (v, 255)).collect(),
        })
    } else {
        Err("Expected PNG or JPEG data".into())
    }
}
impl Image {
    fn sample(&self, u: f32, v: f32, p: RasterParams) -> f32 {
        let x = (u * self.w as f32 - 0.5).clamp(0., (self.w - 1) as f32);
        let y = (v * self.h as f32 - 0.5).clamp(0., (self.h - 1) as f32);
        let at = |i: usize, j: usize| {
            let (l, a) = self.pixels[j.min(self.h - 1) * self.w + i.min(self.w - 1)];
            let l = if p.invert { 255 - l } else { l };
            let changed = ((l as f32 / 255. - 0.5) * (1. + p.contrast)
                / (1. - p.contrast).max(0.001)
                + 0.5
                + p.brightness)
                .clamp(0., 1.);
            (1. - changed) * a as f32 / 255.
        };
        let i = x as usize;
        let row = |j| at(i, j) * (1. - x.fract()) + at(i + 1, j) * x.fract();
        row(y as usize) * (1. - y.fract()) + row(y as usize + 1) * y.fract()
    }
}

const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
const FS: &[(isize, usize, f32)] = &[(1, 0, 7.), (-1, 1, 3.), (0, 1, 5.), (1, 1, 1.)];
const ATKINSON: &[(isize, usize, f32)] = &[
    (1, 0, 2.),
    (2, 0, 2.),
    (-1, 1, 2.),
    (0, 1, 2.),
    (1, 1, 2.),
    (0, 2, 2.),
];

/// Darkness is represented spatially, never by overriding the selected pen.
/// Quantized greys use centred partial-width pulses inside each sample cell.
pub(super) fn render(
    pass: &mut CompiledPass,
    obj: &SceneObject,
    t: Affine2D,
    p: RasterParams,
    assets: &dyn AssetLookup,
) -> Result<Vec<(Point, Point)>, String> {
    let ObjectKind::Raster {
        asset_id,
        width_mm: w,
        height_mm: h,
        width_px,
        height_px,
    } = &obj.kind
    else {
        return Err("Raster operation requires an image".into());
    };
    let (w, h) = (*w, *h);
    if !p.dpi.is_finite()
        || p.dpi <= 0.
        || !(0.0..=1.).contains(&p.brightness.abs())
        || !(0.0..=1.).contains(&p.contrast.abs())
        || !p.overscan_mm.is_finite()
        || p.overscan_mm < 0.
        || !(w > 0. && h > 0. && w.is_finite() && h.is_finite())
    {
        return Err("Invalid raster size, DPI, overscan or tone adjustment".into());
    }
    let im = decode(assets.get_bytes(asset_id).ok_or("Missing image asset")?)?;
    if (im.w, im.h) != (*width_px as usize, *height_px as usize) || im.w == 0 || im.h == 0 {
        return Err("Asset dimensions differ from the document".into());
    }
    let [a, b, c, d, ..] = t.0;
    let mm = w * a.hypot(b);
    let nx = (mm * p.dpi / 25.4).round().max(1.) as usize;
    let ny = (h * c.hypot(d) * p.dpi / 25.4).round().max(1.) as usize;
    if nx.saturating_mul(ny) > MAX_PIXELS || nx.max(ny) > 100_000 {
        return Err("Raster too large at this resolution".into());
    }
    let mut errors = vec![vec![0f32; nx]; 3];
    let mut row = vec![0f32; nx];
    let mut travel = vec![];
    for j in 0..ny {
        let reverse = p.bidirectional && j % 2 == 1;
        let v = (j as f32 + 0.5) / ny as f32;
        for (k, sample) in row.iter_mut().enumerate() {
            let i = if reverse { nx - 1 - k } else { k };
            let value = im.sample((i as f32 + 0.5) / nx as f32, v, p);
            let target = (value + errors[j % 3][i]).clamp(0., 1.);
            let amount = match p.dither {
                DitherMode::GrayscaleLevels => (value * 15.).round() / 15.,
                DitherMode::Bayer4x4 => f32::from(value > (BAYER[j % 4][i % 4] as f32 + 0.5) / 16.),
                DitherMode::Threshold => f32::from(value > 1. - p.threshold as f32 / 255.),
                DitherMode::FloydSteinberg | DitherMode::Atkinson => {
                    let output = f32::from(target >= 0.5 && value > 0.);
                    let kernel = if p.dither == DitherMode::Atkinson {
                        ATKINSON
                    } else {
                        FS
                    };
                    for &(dx, dy, weight) in kernel {
                        let x = i as isize + if reverse { -dx } else { dx };
                        if (0..nx as isize).contains(&x) {
                            errors[(j + dy) % 3][x as usize] += (target - output) * weight / 16.;
                        }
                    }
                    output
                }
            };
            *sample = amount;
        }
        errors[j % 3].fill(0.);
        let at = |k: f64| {
            let u = k / nx as f64;
            t.apply(Point::new(
                w * if reverse { 1. - u } else { u },
                h * (j as f64 + 0.5) / ny as f64,
            ))
        };
        let before = pass.strokes.len();
        let mut i = 0;
        while i < nx {
            let amount = row[i];
            if amount == 0. {
                i += 1;
                continue;
            }
            let margin = (1. - f64::from(amount)) / 2.;
            let start = i;
            i += 1;
            while amount == 1. && i < nx && row[i] == 1. {
                i += 1
            }
            pass.strokes
                .push((obj.id, at(start as f64 + margin), at(i as f64 - margin)));
            if pass.strokes.len() > MAX_SEGMENTS {
                return Err("Too many raster strokes".into());
            }
        }
        if p.overscan_mm > 0. && before < pass.strokes.len() {
            let delta = nx as f64 * p.overscan_mm / mm;
            travel.push((at(-delta), pass.strokes[before].1));
            travel.push((pass.strokes.last().unwrap().2, at(nx as f64 + delta)));
        }
    }
    Ok(travel)
}
