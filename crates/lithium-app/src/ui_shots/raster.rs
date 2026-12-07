//! A CPU rasteriser for egui's tessellated output, so the GUI can be
//! rendered to a PNG with no GPU, window or world (`docs/systems/gui.md`
//! "Rendering the GUI without the game"). Triangles are filled with the
//! top-left rule (egui's feathered edges do the anti-aliasing), textures
//! sampled bilinearly, and colours blended premultiplied in gamma space,
//! as egui's own renderers do.

use std::collections::HashMap;

use egui::epaint::{ClippedPrimitive, ImageData, Primitive, TextureId, Vertex};
use egui::{Color32, TextureFilter, TextureOptions, TextureWrapMode, TexturesDelta};

/// A texture egui asked for, premultiplied RGBA in 0..1.
struct Texture {
    size: [usize; 2],
    texels: Vec<[f32; 4]>,
    options: TextureOptions,
}

impl Texture {
    /// Sample at normalised `uv`: repeating or clamped at the edges,
    /// nearest or bilinear, as the texture's options say.
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let [w, h] = self.size;
        let (u, v) = if self.options.wrap_mode == TextureWrapMode::Repeat {
            (u.rem_euclid(1.0), v.rem_euclid(1.0))
        } else {
            (u, v)
        };
        if self.options.magnification == TextureFilter::Nearest {
            let x = ((u * w as f32) as usize).min(w - 1);
            let y = ((v * h as f32) as usize).min(h - 1);
            return self.texels[x + y * w];
        }
        let x = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
        let y = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let t = |x: usize, y: usize| self.texels[x + y * w];
        let (a, b, c, d) = (t(x0, y0), t(x1, y0), t(x0, y1), t(x1, y1));
        std::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = c[i] + (d[i] - c[i]) * fx;
            top + (bottom - top) * fy
        })
    }
}

fn unit(c: Color32) -> [f32; 4] {
    c.to_array().map(|v| v as f32 / 255.0)
}

/// A frame being drawn and the textures egui has set.
pub(crate) struct Canvas {
    width: usize,
    height: usize,
    /// Premultiplied RGBA in 0..1, row major.
    pixels: Vec<[f32; 4]>,
    textures: HashMap<TextureId, Texture>,
}

impl Canvas {
    /// A canvas of `width` x `height` pixels over `backdrop` (opaque,
    /// the same size).
    pub(crate) fn new(backdrop: &image::RgbaImage) -> Self {
        let (width, height) = (backdrop.width() as usize, backdrop.height() as usize);
        let mut c = Self {
            width,
            height,
            pixels: Vec::new(),
            textures: HashMap::new(),
        };
        c.clear(backdrop);
        c
    }

    /// Start a new frame over `backdrop`; the textures are kept.
    pub(crate) fn clear(&mut self, backdrop: &image::RgbaImage) {
        self.pixels = backdrop
            .pixels()
            .map(|p| p.0.map(|v| v as f32 / 255.0))
            .collect();
    }

    /// Apply a frame's texture changes (the font atlas and its patches).
    pub(crate) fn textures(&mut self, delta: &TexturesDelta) {
        for (id, d) in delta
            .set
            .iter()
            .flat_map(|(id, ds)| ds.iter().map(move |d| (id, d)))
        {
            let ImageData::Color(img) = &d.image;
            let texels: Vec<[f32; 4]> = img.pixels.iter().map(|&c| unit(c)).collect();
            match d.pos {
                None => {
                    self.textures.insert(
                        *id,
                        Texture {
                            size: img.size,
                            texels,
                            options: d.options,
                        },
                    );
                }
                Some([px, py]) => {
                    let t = self
                        .textures
                        .get_mut(id)
                        .expect("egui patches only textures it set");
                    let [w, h] = img.size;
                    for y in 0..h {
                        for x in 0..w {
                            t.texels[px + x + (py + y) * t.size[0]] = texels[x + y * w];
                        }
                    }
                }
            }
        }
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    /// Draw `prims`, tessellated at `ppp` pixels per point.
    pub(crate) fn draw(&mut self, prims: &[ClippedPrimitive], ppp: f32) {
        for p in prims {
            let Primitive::Mesh(mesh) = &p.primitive else {
                continue;
            };
            let Some(tex) = self.textures.remove(&mesh.texture_id) else {
                continue;
            };
            let clip = [
                (p.clip_rect.min.x * ppp).round().max(0.0) as usize,
                (p.clip_rect.min.y * ppp).round().max(0.0) as usize,
                ((p.clip_rect.max.x * ppp).round().max(0.0) as usize).min(self.width),
                ((p.clip_rect.max.y * ppp).round().max(0.0) as usize).min(self.height),
            ];
            for t in mesh.indices.as_chunks::<3>().0 {
                let v = t.map(|i| mesh.vertices[i as usize]);
                self.triangle(&v, ppp, clip, &tex);
            }
            self.textures.insert(mesh.texture_id, tex);
        }
    }

    fn triangle(&mut self, v: &[Vertex; 3], ppp: f32, clip: [usize; 4], tex: &Texture) {
        let p = v.map(|v| (v.pos.x * ppp, v.pos.y * ppp));
        let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| {
            (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0)
        };
        let mut idx = [0, 1, 2];
        let mut area = edge(p[0], p[1], p[2].0, p[2].1);
        if area == 0.0 {
            return;
        }
        if area < 0.0 {
            idx = [0, 2, 1];
            area = -area;
        }
        let q = idx.map(|i| p[i]);
        let col = idx.map(|i| unit(v[i].color));
        let uv = idx.map(|i| v[i].uv);
        // Edge k runs from q[k] to q[(k+1)%3] and weights the opposite
        // vertex q[(k+2)%3]. With this winding (y down) a top edge runs
        // right and a left edge up; those own the pixels on them.
        let owns = |k: usize| {
            let (a, b) = (q[k], q[(k + 1) % 3]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            (dy == 0.0 && dx > 0.0) || dy < 0.0
        };
        let own = [owns(0), owns(1), owns(2)];
        let min_x = (q
            .iter()
            .map(|q| q.0)
            .fold(f32::MAX, f32::min)
            .floor()
            .max(0.0) as usize)
            .max(clip[0]);
        let max_x = (q
            .iter()
            .map(|q| q.0)
            .fold(f32::MIN, f32::max)
            .ceil()
            .max(0.0) as usize)
            .min(clip[2]);
        let min_y = (q
            .iter()
            .map(|q| q.1)
            .fold(f32::MAX, f32::min)
            .floor()
            .max(0.0) as usize)
            .max(clip[1]);
        let max_y = (q
            .iter()
            .map(|q| q.1)
            .fold(f32::MIN, f32::max)
            .ceil()
            .max(0.0) as usize)
            .min(clip[3]);
        for y in min_y..max_y {
            let py = y as f32 + 0.5;
            for x in min_x..max_x {
                let px = x as f32 + 0.5;
                let e = [
                    edge(q[0], q[1], px, py),
                    edge(q[1], q[2], px, py),
                    edge(q[2], q[0], px, py),
                ];
                if (0..3).any(|k| e[k] < 0.0 || (e[k] == 0.0 && !own[k])) {
                    continue;
                }
                // Weights of q[2], q[0], q[1] (the vertex opposite each edge).
                let w = [e[1] / area, e[2] / area, e[0] / area];
                let u = w[0] * uv[0].x + w[1] * uv[1].x + w[2] * uv[2].x;
                let vv = w[0] * uv[0].y + w[1] * uv[1].y + w[2] * uv[2].y;
                let t = tex.sample(u, vv);
                let src: [f32; 4] = std::array::from_fn(|i| {
                    t[i] * (w[0] * col[0][i] + w[1] * col[1][i] + w[2] * col[2][i])
                });
                let d = &mut self.pixels[x + y * self.width];
                for i in 0..4 {
                    d[i] = src[i] + d[i] * (1.0 - src[3]);
                }
            }
        }
    }

    /// The frame as an opaque 8-bit image.
    pub(crate) fn image(&self) -> image::RgbaImage {
        let mut out = image::RgbaImage::new(self.width as u32, self.height as u32);
        for (o, p) in out.pixels_mut().zip(&self.pixels) {
            let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            o.0 = [c(p[0]), c(p[1]), c(p[2]), 255];
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two triangles sharing a diagonal fill a translucent square once:
    /// no pixel is blended twice (the top-left rule).
    #[test]
    fn shared_edges_are_filled_once() {
        let backdrop = image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 255]));
        let mut c = Canvas::new(&backdrop);
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(8.0, 8.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.painter().rect_filled(
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(8.0, 8.0)),
                    0.0,
                    Color32::from_white_alpha(128),
                );
            },
        );
        c.textures(&out.textures_delta);
        out.textures_delta.clear();
        c.draw(
            &ctx.tessellate(out.shapes, out.pixels_per_point),
            out.pixels_per_point,
        );
        let img = c.image();
        let inner: Vec<u8> = (1..7)
            .flat_map(|y| (1..7).map(move |x| (x, y)))
            .map(|(x, y)| img.get_pixel(x, y).0[0])
            .collect();
        assert!(
            inner.iter().all(|&v| v == inner[0]) && (126..=130).contains(&inner[0]),
            "{inner:?}"
        );
    }
}
