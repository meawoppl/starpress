//! GPU-accelerated WebGL live video rectifier.
//!
//! Renders the live MJPEG `<img>` stream rectified onto the exact calibrated bed-mm plane
//! using the projective homography `H` and radial distortion `r' = r*(1 + k*r^2)` from
//! `shared::CameraMap`, eliminating lens distortion across the entire Figma canvas at zero
//! extra Raspberry Pi CPU cost. Falls back gracefully if WebGL is unavailable.

use crate::viewport::Viewport;
use gloo_timers::callback::Interval;
use shared::{BedOrientation, CameraMap};
use std::rc::Rc;
use wasm_bindgen::JsCast;
use web_sys::{
    HtmlCanvasElement, HtmlImageElement, WebGlProgram, WebGlRenderingContext as GL, WebGlShader,
    WebGlTexture, WebGlUniformLocation,
};
use yew::prelude::*;

const VERT_SRC: &str = r#"
attribute vec2 a_pos;
varying vec2 v_uv;
void main() {
    v_uv = a_pos * 0.5 + 0.5;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

const FRAG_SRC: &str = r#"
precision highp float;
varying vec2 v_uv;

uniform sampler2D u_tex;
uniform vec2 u_view;      // viewport width, height in CSS px
uniform vec2 u_centre;    // viewport centre in bed mm
uniform float u_px_per_mm;
uniform vec2 u_pic;       // raw picture dimensions (2028, 1520)
uniform vec4 u_b2g;       // 2x2 row-major matrix: screen bed mm -> galvo mm
uniform vec4 u_h0;        // h[0..4]
uniform vec4 u_h1;        // h[4..8]
uniform float u_k;        // radial distortion k
uniform float u_dimmer;   // brightness multiplier (0.25..1.0)
uniform float u_has_tex;  // 1.0 once live frame uploaded

void main() {
    // Convert screen UV (origin bottom-left in GL) to CSS screen coords (origin top-left)
    float sx = v_uv.x * u_view.x;
    float sy = (1.0 - v_uv.y) * u_view.y;

    // Screen px -> upright screen bed mm (+x right, +y down)
    float bed_x = u_centre.x + (sx - 0.5 * u_view.x) / u_px_per_mm;
    float bed_y = u_centre.y + (sy - 0.5 * u_view.y) / u_px_per_mm;

    // Screen bed mm -> physical galvo mm (incorporates operator rotation & H/V flip)
    float gx = (u_b2g.x * bed_x + u_b2g.y * bed_y) / 50.0;
    float gy = (u_b2g.z * bed_x + u_b2g.w * bed_y) / 50.0;

    // Projective H (normalized galvo -> ideal normalized picture)
    float z = 1.0 + u_h1.z * gx + u_h1.w * gy;
    if (abs(z) < 1e-5 || u_has_tex < 0.5) {
        gl_FragColor = vec4(0.055, 0.045, 0.038, 1.0);
        return;
    }
    float u = (u_h0.x * gx + u_h0.y * gy + u_h0.z) / z;
    float v = (u_h0.w * gx + u_h1.x * gy + u_h1.y) / z;

    // Radial distortion r' = r * (1 + k * r^2) around sensor centre (1014, 760)
    float r2 = u * u + v * v;
    float s = 500.0 * (1.0 + u_k * r2);
    float px = 1014.0 + s * u;
    float py = 760.0 + s * v;

    vec2 tex_uv = vec2(px / u_pic.x, py / u_pic.y);
    if (tex_uv.x < 0.0 || tex_uv.x > 1.0 || tex_uv.y < 0.0 || tex_uv.y > 1.0) {
        // Subtle warm obsidian outside camera FOV
        gl_FragColor = vec4(0.055, 0.045, 0.038, 1.0);
        return;
    }

    vec3 rgb = texture2D(u_tex, tex_uv).rgb * u_dimmer;
    // Slight darkened vignette outside the reachable +-34.5 mm field
    if (abs(bed_x) > 34.5 || abs(bed_y) > 34.5) {
        rgb *= 0.68;
    }
    gl_FragColor = vec4(rgb, 1.0);
}
"#;

struct GlState {
    gl: GL,
    program: WebGlProgram,
    texture: WebGlTexture,
    u_view: Option<WebGlUniformLocation>,
    u_centre: Option<WebGlUniformLocation>,
    u_px_per_mm: Option<WebGlUniformLocation>,
    u_pic: Option<WebGlUniformLocation>,
    u_b2g: Option<WebGlUniformLocation>,
    u_h0: Option<WebGlUniformLocation>,
    u_h1: Option<WebGlUniformLocation>,
    u_k: Option<WebGlUniformLocation>,
    u_dimmer: Option<WebGlUniformLocation>,
    u_has_tex: Option<WebGlUniformLocation>,
}

fn compile_shader(gl: &GL, kind: u32, src: &str) -> Option<WebGlShader> {
    let shader = gl.create_shader(kind)?;
    gl.shader_source(&shader, src);
    gl.compile_shader(&shader);
    if gl
        .get_shader_parameter(&shader, GL::COMPILE_STATUS)
        .as_bool()
        .unwrap_or(false)
    {
        Some(shader)
    } else {
        gl.delete_shader(Some(&shader));
        None
    }
}

fn init_gl(canvas: &HtmlCanvasElement) -> Option<GlState> {
    let gl = canvas
        .get_context("webgl")
        .ok()
        .flatten()?
        .dyn_into::<GL>()
        .ok()?;
    let vs = compile_shader(&gl, GL::VERTEX_SHADER, VERT_SRC)?;
    let fs = compile_shader(&gl, GL::FRAGMENT_SHADER, FRAG_SRC)?;
    let program = gl.create_program()?;
    gl.attach_shader(&program, &vs);
    gl.attach_shader(&program, &fs);
    gl.link_program(&program);
    if !gl
        .get_program_parameter(&program, GL::LINK_STATUS)
        .as_bool()
        .unwrap_or(false)
    {
        return None;
    }
    gl.use_program(Some(&program));

    let buf = gl.create_buffer()?;
    gl.bind_buffer(GL::ARRAY_BUFFER, Some(&buf));
    let quad: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
    unsafe {
        let view = js_sys::Float32Array::view(&quad);
        gl.buffer_data_with_array_buffer_view(GL::ARRAY_BUFFER, &view, GL::STATIC_DRAW);
    }
    let loc = gl.get_attrib_location(&program, "a_pos");
    if loc < 0 {
        return None;
    }
    gl.enable_vertex_attrib_array(loc as u32);
    gl.vertex_attrib_pointer_with_i32(loc as u32, 2, GL::FLOAT, false, 0, 0);

    let texture = gl.create_texture()?;
    gl.bind_texture(GL::TEXTURE_2D, Some(&texture));
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_WRAP_S, GL::CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_WRAP_T, GL::CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_MIN_FILTER, GL::LINEAR as i32);
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_MAG_FILTER, GL::LINEAR as i32);

    let u = |name: &str| gl.get_uniform_location(&program, name);
    Some(GlState {
        u_view: u("u_view"),
        u_centre: u("u_centre"),
        u_px_per_mm: u("u_px_per_mm"),
        u_pic: u("u_pic"),
        u_b2g: u("u_b2g"),
        u_h0: u("u_h0"),
        u_h1: u("u_h1"),
        u_k: u("u_k"),
        u_dimmer: u("u_dimmer"),
        u_has_tex: u("u_has_tex"),
        gl,
        program,
        texture,
    })
}

#[derive(Clone, Copy, PartialEq)]
struct DrawParams {
    viewport: Viewport,
    camera_map: CameraMap,
    orientation: BedOrientation,
    picture: (u32, u32),
    dimmer: f32,
}

fn draw_frame(
    gl_state: &GlState,
    canvas: &HtmlCanvasElement,
    img: &HtmlImageElement,
    p: DrawParams,
) {
    let w = canvas.client_width().max(1) as u32;
    let h = canvas.client_height().max(1) as u32;
    let dpr = web_sys::window()
        .map_or(1.0, |win| win.device_pixel_ratio())
        .clamp(1.0, 2.0);
    let pw = ((f64::from(w) * dpr).round() as u32).max(1);
    let ph = ((f64::from(h) * dpr).round() as u32).max(1);
    if canvas.width() != pw || canvas.height() != ph {
        canvas.set_width(pw);
        canvas.set_height(ph);
    }

    let gl = &gl_state.gl;
    gl.viewport(0, 0, pw as i32, ph as i32);
    gl.use_program(Some(&gl_state.program));
    gl.bind_texture(GL::TEXTURE_2D, Some(&gl_state.texture));

    let has_tex = if img.complete() && img.natural_width() > 0 && img.natural_height() > 0 {
        let _ = gl.tex_image_2d_with_u32_and_u32_and_image(
            GL::TEXTURE_2D,
            0,
            GL::RGBA as i32,
            GL::RGBA,
            GL::UNSIGNED_BYTE,
            img,
        );
        1.0
    } else {
        0.0
    };

    gl.uniform2f(gl_state.u_view.as_ref(), w as f32, h as f32);
    gl.uniform2f(
        gl_state.u_centre.as_ref(),
        p.viewport.cx as f32,
        p.viewport.cy as f32,
    );
    gl.uniform1f(gl_state.u_px_per_mm.as_ref(), p.viewport.px_per_mm as f32);
    gl.uniform2f(
        gl_state.u_pic.as_ref(),
        p.picture.0 as f32,
        p.picture.1 as f32,
    );
    let b2g = p.orientation.bed_to_galvo_matrix();
    gl.uniform4f(gl_state.u_b2g.as_ref(), b2g[0], b2g[1], b2g[2], b2g[3]);
    let m = p.camera_map.h;
    gl.uniform4f(
        gl_state.u_h0.as_ref(),
        m[0] as f32,
        m[1] as f32,
        m[2] as f32,
        m[3] as f32,
    );
    gl.uniform4f(
        gl_state.u_h1.as_ref(),
        m[4] as f32,
        m[5] as f32,
        m[6] as f32,
        m[7] as f32,
    );
    gl.uniform1f(gl_state.u_k.as_ref(), p.camera_map.k as f32);
    gl.uniform1f(gl_state.u_dimmer.as_ref(), p.dimmer);
    gl.uniform1f(gl_state.u_has_tex.as_ref(), has_tex);
    gl.draw_arrays(GL::TRIANGLE_STRIP, 0, 4);
}

#[derive(Properties, PartialEq)]
pub struct Props {
    pub source: String,
    pub viewport: Viewport,
    pub camera_map: CameraMap,
    pub orientation: BedOrientation,
    pub picture: (u32, u32),
    pub dimmer: f32,
    pub rectified: bool,
}

#[function_component(WebGlVideo)]
pub fn webgl_video(p: &Props) -> Html {
    let canvas_ref = use_node_ref();
    let img_ref = use_node_ref();
    let gl_ref = use_mut_ref(|| None::<GlState>);
    let gl_failed = use_state(|| false);
    let params_ref = use_mut_ref(|| DrawParams {
        viewport: p.viewport,
        camera_map: p.camera_map,
        orientation: p.orientation,
        picture: p.picture,
        dimmer: p.dimmer,
    });
    *params_ref.borrow_mut() = DrawParams {
        viewport: p.viewport,
        camera_map: p.camera_map,
        orientation: p.orientation,
        picture: p.picture,
        dimmer: p.dimmer,
    };

    // Immediate redraw whenever viewport/camera_map/orientation/dimmer updates (60fps smooth pan/zoom).
    {
        let (canvas_ref, img_ref, gl_ref, params_ref) = (
            canvas_ref.clone(),
            img_ref.clone(),
            gl_ref.clone(),
            params_ref.clone(),
        );
        let draw_key = (
            p.viewport,
            p.camera_map,
            p.orientation,
            p.picture,
            p.dimmer.to_bits(),
            p.rectified,
        );
        use_effect_with(draw_key, move |(_, _, _, _, _, rectified)| {
            if *rectified {
                if let (Some(canvas), Some(img), Some(state)) = (
                    canvas_ref.cast::<HtmlCanvasElement>(),
                    img_ref.cast::<HtmlImageElement>(),
                    gl_ref.borrow().as_ref(),
                ) {
                    draw_frame(state, &canvas, &img, *params_ref.borrow());
                }
            }
        });
    }

    // Initialize WebGL once and refresh the live MJPEG texture at ~16 fps (camera is 10 fps).
    {
        let (canvas_ref, img_ref, gl_ref, params_ref, gl_failed) = (
            canvas_ref.clone(),
            img_ref.clone(),
            gl_ref.clone(),
            params_ref.clone(),
            gl_failed.clone(),
        );
        use_effect_with(p.rectified, move |&rectified| {
            let mut timer: Option<Interval> = None;
            if rectified {
                if let Some(canvas) = canvas_ref.cast::<HtmlCanvasElement>() {
                    let initialized = {
                        let mut slot = gl_ref.borrow_mut();
                        if slot.is_none() {
                            *slot = init_gl(&canvas);
                        }
                        slot.is_some()
                    };
                    if !initialized {
                        gl_failed.set(true);
                    } else {
                        let gl_ref = Rc::clone(&gl_ref);
                        let params_ref = Rc::clone(&params_ref);
                        timer = Some(Interval::new(60, move || {
                            if let (Some(canvas), Some(img), Some(state)) = (
                                canvas_ref.cast::<HtmlCanvasElement>(),
                                img_ref.cast::<HtmlImageElement>(),
                                gl_ref.borrow().as_ref(),
                            ) {
                                draw_frame(state, &canvas, &img, *params_ref.borrow());
                            }
                        }));
                    }
                }
            }
            move || drop(timer)
        });
    }

    let show_raw = !p.rectified || *gl_failed;
    let img_style = if show_raw {
        if p.orientation.is_identity() {
            format!("opacity:{:.2}", p.dimmer)
        } else {
            let sx = if p.orientation.flip_x { -1 } else { 1 };
            let sy = if p.orientation.flip_y { -1 } else { 1 };
            let deg = p.orientation.degrees();
            format!(
                "opacity:{:.2};transform:scale({sx},{sy}) rotate({deg}deg)",
                p.dimmer
            )
        }
    } else {
        "position:absolute;width:1px;height:1px;opacity:0;pointer-events:none".into()
    };

    html! {
        <>
            <img
                ref={img_ref}
                class={classes!("studio-video-img", show_raw.then_some("raw"))}
                src={p.source.clone()}
                style={img_style}
                alt="Live camera view of the laser bed"
                draggable="false"
            />
            if !show_raw {
                <canvas ref={canvas_ref} class="studio-video-gl" />
            }
        </>
    }
}
