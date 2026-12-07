//! Drawing a [`Scene`] with OpenGL ES 3: one quad per item, one shader.
//!
//! GL calls are `unsafe` in glow; they are allowed in this module only.
#![allow(unsafe_code)]

pub mod gpu;
pub mod icons;
pub mod text;

use std::collections::HashMap;

use anyhow::{Context as _, anyhow};
use glow::HasContext;

use crate::{
    model::apps::find_icon,
    scene::{Item, Scene},
};

/// A texture and its logical size.
struct Tex {
    tex: glow::Texture,
    w: f32,
    h: f32,
}

struct Uniforms {
    screen: Option<glow::UniformLocation>,
    center: Option<glow::UniformLocation>,
    half_quad: Option<glow::UniformLocation>,
    kind: Option<glow::UniformLocation>,
    shape: Option<glow::UniformLocation>,
    px: Option<glow::UniformLocation>,
    glow: Option<glow::UniformLocation>,
    pulse: Option<glow::UniformLocation>,
    alpha: Option<glow::UniformLocation>,
    strength: Option<glow::UniformLocation>,
    grey: Option<glow::UniformLocation>,
    clip: Option<glow::UniformLocation>,
    selected: Option<glow::UniformLocation>,
}

pub struct Renderer {
    gl: glow::Context,
    program: glow::Program,
    vao: glow::VertexArray,
    u: Uniforms,
    fonts: text::Fonts,
    texts: text::Cache<Option<Tex>>,
    icons: HashMap<String, Option<Tex>>,
    /// The peeked picture's texture (one at a time) and its id.
    picture: Option<(u64, Tex)>,
    scale: f32,
}

/// The page behind everything: Safyre's near-white.
const PAGE: f32 = 0.97;
/// Icon textures are drawn at this many pixels.
const ICON_PX: u32 = 96;

impl Renderer {
    pub fn new(gl: glow::Context) -> anyhow::Result<Renderer> {
        // SAFETY: the context is current on this thread (made so by `gpu`),
        // and every object created here is used only with it.
        unsafe {
            let program = gl.create_program().map_err(|e| anyhow!(e))?;
            let mut shaders = Vec::new();
            for (kind, src) in [
                (glow::VERTEX_SHADER, include_str!("shaders/quad.vert")),
                (glow::FRAGMENT_SHADER, include_str!("shaders/shape.frag")),
            ] {
                let s = gl.create_shader(kind).map_err(|e| anyhow!(e))?;
                gl.shader_source(s, src);
                gl.compile_shader(s);
                if !gl.get_shader_compile_status(s) {
                    return Err(anyhow!("shader: {}", gl.get_shader_info_log(s)));
                }
                gl.attach_shader(program, s);
                shaders.push(s);
            }
            gl.bind_attrib_location(program, 0, "corner");
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(anyhow!("link: {}", gl.get_program_info_log(program)));
            }
            for s in shaders {
                gl.detach_shader(program, s);
                gl.delete_shader(s);
            }
            let vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer().map_err(|e| anyhow!(e))?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let corners: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
            let bytes: Vec<u8> = corners.iter().flat_map(|f| f.to_ne_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);
            let loc = |n: &str| gl.get_uniform_location(program, n);
            let u = Uniforms {
                screen: loc("screen"),
                center: loc("center"),
                half_quad: loc("half_quad"),
                kind: loc("kind"),
                shape: loc("shape"),
                px: loc("px"),
                glow: loc("glow"),
                pulse: loc("pulse"),
                alpha: loc("alpha"),
                strength: loc("strength"),
                grey: loc("grey"),
                clip: loc("clip"),
                selected: loc("selected"),
            };
            gl.use_program(Some(program));
            gl.uniform_1_i32(loc("tex").as_ref(), 0);
            Ok::<_, anyhow::Error>(Renderer {
                gl,
                program,
                vao,
                u,
                fonts: text::Fonts::load(),
                texts: text::Cache::default(),
                icons: HashMap::new(),
                picture: None,
                scale: 1.0,
            })
        }
        .context("setting up drawing")
    }

    /// The screen's scale changed: text must be drawn again at the new size.
    pub fn set_scale(&mut self, scale: f32) {
        if scale != self.scale {
            self.scale = scale;
            let gl = &self.gl;
            // SAFETY: textures belong to this context.
            self.texts.clear(|t| {
                if let Some(t) = t {
                    unsafe { gl.delete_texture(t.tex) }
                }
            });
        }
    }

    /// Draw `scene` on a `w`×`h` logical window of `phys` pixels.
    pub fn draw(&mut self, scene: &Scene, w: f32, h: f32, phys: (u32, u32), pulse: f32) {
        // SAFETY: context current; uniforms and the VAO belong to it.
        unsafe {
            let gl = &self.gl;
            gl.viewport(0, 0, phys.0 as i32, phys.1 as i32);
            gl.clear_color(PAGE, PAGE, PAGE * 0.995, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.uniform_2_f32(self.u.screen.as_ref(), w, h);
            gl.uniform_1_f32(self.u.px.as_ref(), 1.0 / self.scale);
            gl.uniform_1_f32(self.u.pulse.as_ref(), pulse);
            gl.uniform_4_f32(self.u.clip.as_ref(), 0.0, 0.0, 0.0, 0.0);
        }
        for item in &scene.items {
            match item {
                Item::Clip(o) => {
                    let (cx, cy, rx, ry) =
                        o.map_or((0.0, 0.0, 0.0, 0.0), |o| (o.cx, o.cy, o.rx, o.ry));
                    // SAFETY: as above.
                    unsafe {
                        self.gl.uniform_4_f32(self.u.clip.as_ref(), cx, cy, rx, ry);
                    }
                }
                Item::Ring {
                    cx,
                    cy,
                    rx,
                    ry,
                    strength,
                } => {
                    self.set(2, (*cx, *cy), (rx + 4.0, ry + 4.0), (*rx, *ry), 0.0, 1.0);
                    // SAFETY: as above.
                    unsafe {
                        self.gl.uniform_1_f32(self.u.strength.as_ref(), *strength);
                    }
                    self.quad();
                }
                Item::Drop {
                    x,
                    y,
                    w,
                    h,
                    glow,
                    alpha,
                    selected,
                } => {
                    let (hw, hh) = (w / 2.0, h / 2.0);
                    self.set(0, (*x, *y), (hw + 28.0, hh + 28.0), (hw, hh), *glow, *alpha);
                    self.selected(*selected);
                    self.quad();
                }
                Item::Bead {
                    x,
                    y,
                    r,
                    glow,
                    icon,
                    alpha,
                    selected,
                } => {
                    self.set(1, (*x, *y), (r + 28.0, r + 28.0), (*r, *r), *glow, *alpha);
                    self.selected(*selected);
                    self.quad();
                    if let Some(name) = icon
                        && let Some(tex) = self.icon(name)
                    {
                        let s = r * 0.74;
                        self.set(4, (*x, *y), (s, s), (s, s), 0.0, *alpha);
                        self.texture(tex);
                        self.quad();
                    }
                }
                Item::Pill { x, y, w, h, alpha } => {
                    let (hw, hh) = (w / 2.0, h / 2.0);
                    self.set(5, (*x, *y), (hw + 14.0, hh + 14.0), (hw, hh), 0.0, *alpha);
                    self.quad();
                }
                Item::Spot { x, y, r, alpha } => {
                    self.set(6, (*x, *y), (r + 4.0, r + 4.0), (*r, *r), 0.0, *alpha);
                    self.quad();
                }
                Item::Picture {
                    x,
                    y,
                    w,
                    h,
                    pic,
                    alpha,
                } => {
                    if self.picture.as_ref().map(|p| p.0) != Some(pic.id) {
                        if let Some((_, old)) = self.picture.take() {
                            // SAFETY: the texture belongs to this context.
                            unsafe { self.gl.delete_texture(old.tex) }
                        }
                        let raster = text::Raster {
                            width: pic.width,
                            height: pic.height,
                            rgba: pic.rgba.clone(),
                        };
                        self.picture = Self::upload(&self.gl, &raster, 1.0).map(|t| (pic.id, t));
                    }
                    if let Some((_, tex)) = &self.picture {
                        let tex = tex.tex;
                        let half = (w / 2.0, h / 2.0);
                        self.set(7, (*x, *y), half, half, 0.0, *alpha);
                        self.texture(tex);
                        self.quad();
                    }
                }
                Item::Line {
                    x,
                    y,
                    text,
                    size,
                    grey,
                    alpha,
                } => {
                    let px = (size * self.scale).round().max(1.0);
                    let Some((tex, tw, th)) = self.text(text, px) else {
                        continue;
                    };
                    self.set(
                        3,
                        (x + tw / 2.0, *y),
                        (tw / 2.0, th / 2.0),
                        (0.0, 0.0),
                        0.0,
                        *alpha,
                    );
                    // SAFETY: as above.
                    unsafe {
                        self.gl.uniform_1_f32(self.u.grey.as_ref(), *grey);
                    }
                    self.texture(tex);
                    self.quad();
                }
                Item::Label {
                    x,
                    y,
                    text,
                    size,
                    zoom,
                    grey,
                    alpha,
                    ..
                } => {
                    // Drawn at its resting size, scaled while zooming.
                    let px = (size * self.scale).round().max(1.0);
                    let Some((tex, tw, th)) = self.text(text, px) else {
                        continue;
                    };
                    let half = (tw * zoom / 2.0, th * zoom / 2.0);
                    self.set(3, (*x, *y), half, (0.0, 0.0), 0.0, *alpha);
                    // SAFETY: as above.
                    unsafe {
                        self.gl.uniform_1_f32(self.u.grey.as_ref(), *grey);
                    }
                    self.texture(tex);
                    self.quad();
                }
            }
        }
    }

    fn set(
        &self,
        kind: i32,
        c: (f32, f32),
        half: (f32, f32),
        shape: (f32, f32),
        glow: f32,
        alpha: f32,
    ) {
        // SAFETY: context current; locations from this program.
        unsafe {
            let gl = &self.gl;
            gl.uniform_1_i32(self.u.kind.as_ref(), kind);
            gl.uniform_2_f32(self.u.center.as_ref(), c.0, c.1);
            gl.uniform_2_f32(self.u.half_quad.as_ref(), half.0, half.1);
            gl.uniform_2_f32(self.u.shape.as_ref(), shape.0, shape.1);
            gl.uniform_1_f32(self.u.glow.as_ref(), glow);
            gl.uniform_1_f32(self.u.alpha.as_ref(), alpha);
            gl.uniform_1_f32(self.u.selected.as_ref(), 0.0);
        }
    }

    /// Mark the next drop or bead as carried (after `set`).
    fn selected(&self, on: bool) {
        // SAFETY: context current; location from this program.
        unsafe {
            self.gl
                .uniform_1_f32(self.u.selected.as_ref(), if on { 1.0 } else { 0.0 });
        }
    }

    fn texture(&self, tex: glow::Texture) {
        // SAFETY: the texture belongs to this context.
        unsafe {
            self.gl.active_texture(glow::TEXTURE0);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        }
    }

    fn quad(&self) {
        // SAFETY: the VAO bound in `draw` holds four corners.
        unsafe { self.gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4) }
    }

    fn upload(gl: &glow::Context, r: &text::Raster, scale: f32) -> Option<Tex> {
        // SAFETY: context current; the pixel slice is width*height*4 bytes.
        unsafe {
            let tex = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA as i32,
                r.width as i32,
                r.height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&r.rgba)),
            );
            Some(Tex {
                tex,
                w: r.width as f32 / scale,
                h: r.height as f32 / scale,
            })
        }
    }

    fn text(&mut self, text: &str, px: f32) -> Option<(glow::Texture, f32, f32)> {
        let (gl, fonts, scale) = (&self.gl, &self.fonts, self.scale);
        let made = self.texts.get_or(
            (text, px as u32),
            || {
                fonts
                    .raster(text, px)
                    .and_then(|r| Self::upload(gl, &r, scale))
            },
            // SAFETY: textures belong to this context.
            |t| {
                if let Some(t) = t {
                    unsafe { gl.delete_texture(t.tex) }
                }
            },
        );
        made.as_ref().map(|t| (t.tex, t.w, t.h))
    }

    fn icon(&mut self, name: &str) -> Option<glow::Texture> {
        if !self.icons.contains_key(name) {
            let tex = find_icon(name)
                .and_then(|p| icons::load(&p, ICON_PX))
                .and_then(|r| Self::upload(&self.gl, &r, 1.0));
            self.icons.insert(name.to_string(), tex);
        }
        self.icons[name].as_ref().map(|t| t.tex)
    }
}
