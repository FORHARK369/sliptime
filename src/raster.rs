//! A small CPU rasterizer for egui meshes.
//!
//! No GPU, no driver: the whole UI is a few thousand triangles, and filling them on the CPU
//! keeps the process at a few MB instead of the ~80 MB an OpenGL context drags in.
//! Output is premultiplied BGRA (`0xAARRGGBB` per pixel), which is what GDI and DWM expect.

use egui::epaint::{ClippedPrimitive, ImageDelta, Primitive, Vertex};
use egui::{ImageData, TextureId, TexturesDelta};
use std::collections::HashMap;

struct Tex {
    w: usize,
    h: usize,
    /// premultiplied RGBA
    px: Vec<[u8; 4]>,
}

#[derive(Default)]
pub struct Raster {
    tex: HashMap<TextureId, Tex>,
    pub w: usize,
    pub h: usize,
    pub buf: Vec<u32>,
}

impl Raster {
    pub fn set_textures(&mut self, d: &TexturesDelta) {
        for (id, deltas) in &d.set {
            for delta in deltas.iter() {
                self.set_texture(*id, delta);
            }
        }
    }

    pub fn free_textures(&mut self, d: &TexturesDelta) {
        for id in &d.free {
            self.tex.remove(id);
        }
    }

    fn set_texture(&mut self, id: TextureId, d: &ImageDelta) {
        let ImageData::Color(img) = &d.image;
        let [w, h] = img.size();
        let px: Vec<[u8; 4]> = img.pixels().iter().map(|c| c.to_array()).collect();
        match d.pos {
            None => {
                self.tex.insert(id, Tex { w, h, px });
            }
            Some([x0, y0]) => {
                if let Some(t) = self.tex.get_mut(&id) {
                    for y in 0..h {
                        let dst = (y0 + y) * t.w + x0;
                        if dst + w <= t.px.len() {
                            t.px[dst..dst + w].copy_from_slice(&px[y * w..y * w + w]);
                        }
                    }
                }
            }
        }
    }

    /// Release the frame buffer (used while the window is hidden).
    pub fn release(&mut self) {
        self.buf = Vec::new();
        self.w = 0;
        self.h = 0;
    }

    pub fn paint(&mut self, w: usize, h: usize, ppp: f32, prims: &[ClippedPrimitive]) {
        if self.w != w || self.h != h || self.buf.len() != w * h {
            self.w = w;
            self.h = h;
            self.buf = vec![0; w * h];
        } else {
            self.buf.fill(0);
        }
        if w == 0 || h == 0 {
            return;
        }
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 4);
        let band = h.div_ceil(threads);
        let tex = &self.tex;
        if threads == 1 || w * h < 60_000 {
            fill_band(&mut self.buf, w, 0, h, ppp, prims, tex);
            return;
        }
        std::thread::scope(|s| {
            for (i, chunk) in self.buf.chunks_mut(band * w).enumerate() {
                let y0 = i * band;
                let rows = chunk.len() / w;
                s.spawn(move || fill_band(chunk, w, y0, y0 + rows, ppp, prims, tex));
            }
        });
    }
}

#[inline]
fn sample(t: &Tex, u: f32, v: f32) -> [f32; 4] {
    // bilinear, clamp to edge
    let x = u * t.w as f32 - 0.5;
    let y = v * t.h as f32 - 0.5;
    let x0 = x.floor();
    let y0 = y.floor();
    let fx = x - x0;
    let fy = y - y0;
    let cx = |x: f32| (x as i32).clamp(0, t.w as i32 - 1) as usize;
    let cy = |y: f32| (y as i32).clamp(0, t.h as i32 - 1) as usize;
    let (xa, xb, ya, yb) = (cx(x0), cx(x0 + 1.0), cy(y0), cy(y0 + 1.0));
    let p = |x: usize, y: usize| t.px[y * t.w + x];
    let (a, b, c, d) = (p(xa, ya), p(xb, ya), p(xa, yb), p(xb, yb));
    let mut o = [0.0f32; 4];
    for k in 0..4 {
        let top = a[k] as f32 + (b[k] as f32 - a[k] as f32) * fx;
        let bot = c[k] as f32 + (d[k] as f32 - c[k] as f32) * fx;
        o[k] = (top + (bot - top) * fy) / 255.0;
    }
    o
}

fn col(v: &Vertex) -> [f32; 4] {
    let c = v.color.to_array();
    [c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32]
}

/// Fill rows y0..y1 of the image; `out` holds exactly those rows.
fn fill_band(out: &mut [u32], w: usize, y0: usize, y1: usize, ppp: f32, prims: &[ClippedPrimitive], tex: &HashMap<TextureId, Tex>) {
    for p in prims {
        let Primitive::Mesh(m) = &p.primitive else { continue };
        let clip = p.clip_rect;
        let cx0 = (clip.min.x * ppp).round().max(0.0) as i32;
        let cy0 = ((clip.min.y * ppp).round().max(0.0) as i32).max(y0 as i32);
        let cx1 = ((clip.max.x * ppp).round() as i32).min(w as i32);
        let cy1 = ((clip.max.y * ppp).round() as i32).min(y1 as i32);
        if cx0 >= cx1 || cy0 >= cy1 {
            continue;
        }
        let t = tex.get(&m.texture_id);
        for tri in m.indices.chunks_exact(3) {
            let v = [&m.vertices[tri[0] as usize], &m.vertices[tri[1] as usize], &m.vertices[tri[2] as usize]];
            let (x0, y0f) = (v[0].pos.x * ppp, v[0].pos.y * ppp);
            let (x1, y1f) = (v[1].pos.x * ppp, v[1].pos.y * ppp);
            let (x2, y2f) = (v[2].pos.x * ppp, v[2].pos.y * ppp);
            let area = (x1 - x0) * (y2f - y0f) - (x2 - x0) * (y1f - y0f);
            if area.abs() < 1e-6 {
                continue;
            }
            let minx = (x0.min(x1).min(x2).floor() as i32).max(cx0);
            let maxx = (x0.max(x1).max(x2).ceil() as i32).min(cx1);
            let miny = (y0f.min(y1f).min(y2f).floor() as i32).max(cy0);
            let maxy = (y0f.max(y1f).max(y2f).ceil() as i32).min(cy1);
            if minx >= maxx || miny >= maxy {
                continue;
            }
            let c = [col(v[0]), col(v[1]), col(v[2])];
            // skip fully transparent triangles (feathering outside etc.)
            if c[0][3] == 0.0 && c[1][3] == 0.0 && c[2][3] == 0.0 && c[0][0] == 0.0 && c[1][0] == 0.0 && c[2][0] == 0.0 {
                continue;
            }
            // exact edge functions on a 1/16 px grid with the top-left rule: every pixel centre
            // belongs to exactly one of the triangles sharing an edge, so meshes have no seams
            let q = |x: f32| (x * 16.0).round() as i64;
            let (qx, qy) = ([q(x0), q(x1), q(x2)], [q(y0f), q(y1f), q(y2f)]);
            let area2 = (qx[1] - qx[0]) * (qy[2] - qy[0]) - (qy[1] - qy[0]) * (qx[2] - qx[0]);
            if area2 == 0 {
                continue;
            }
            let sg: i64 = if area2 > 0 { 1 } else { -1 };
            let inv = 1.0 / (area2.abs() as f32);
            // edge k runs from vertex k+1 to k+2; its value is the weight of vertex k
            let mut ex = [0i64; 3];
            let mut ey = [0i64; 3];
            let mut e00 = [0i64; 3];
            let mut bias = [0i64; 3];
            let (px0, py0) = (minx as i64 * 16 + 8, miny as i64 * 16 + 8);
            for k in 0..3 {
                let (a, b) = ((k + 1) % 3, (k + 2) % 3);
                // E(p) = (bx-ax)(py-ay) - (by-ay)(px-ax), oriented so inside is positive
                let gx = -(qy[b] - qy[a]) * sg;
                let gy = (qx[b] - qx[a]) * sg;
                ex[k] = gx * 16;
                ey[k] = gy * 16;
                e00[k] = ((qx[b] - qx[a]) * (py0 - qy[a]) - (qy[b] - qy[a]) * (px0 - qx[a])) * sg;
                bias[k] = if gx > 0 || (gx == 0 && gy > 0) { 0 } else { -1 };
            }
            // constant texel when the triangle samples a single uv (the white pixel)
            let same_uv = (v[0].uv - v[1].uv).length_sq() < 1e-12 && (v[0].uv - v[2].uv).length_sq() < 1e-12;
            let flat_tex = match (t, same_uv) {
                (Some(t), true) => Some(sample(t, v[0].uv.x, v[0].uv.y)),
                (None, _) => Some([1.0; 4]),
                _ => None,
            };
            let flat_col = c[0] == c[1] && c[0] == c[2];

            for (ry, py) in (miny..maxy).enumerate() {
                let row = &mut out[(py as usize - y0) * w..(py as usize - y0 + 1) * w];
                let mut e = [e00[0] + ey[0] * ry as i64, e00[1] + ey[1] * ry as i64, e00[2] + ey[2] * ry as i64];
                for px in minx..maxx {
                    if e[0] + bias[0] >= 0 && e[1] + bias[1] >= 0 && e[2] + bias[2] >= 0 {
                        let (w0, w1) = (e[0] as f32 * inv, e[1] as f32 * inv);
                        let w2 = 1.0 - w0 - w1;
                        let mut s = if flat_col {
                            c[0]
                        } else {
                            let mut s = [0.0f32; 4];
                            for k in 0..4 {
                                s[k] = c[0][k] * w0 + c[1][k] * w1 + c[2][k] * w2;
                            }
                            s
                        };
                        let tx = match flat_tex {
                            Some(tx) => tx,
                            None => {
                                let u = v[0].uv.x * w0 + v[1].uv.x * w1 + v[2].uv.x * w2;
                                let vv = v[0].uv.y * w0 + v[1].uv.y * w1 + v[2].uv.y * w2;
                                sample(t.unwrap(), u, vv)
                            }
                        };
                        for k in 0..4 {
                            s[k] *= tx[k];
                        }
                        if s[3] > 0.0 || s[0] > 0.0 || s[1] > 0.0 || s[2] > 0.0 {
                            let d = &mut row[px as usize];
                            let da = (*d >> 24) as f32;
                            let dr = ((*d >> 16) & 0xFF) as f32;
                            let dg = ((*d >> 8) & 0xFF) as f32;
                            let db = (*d & 0xFF) as f32;
                            let k = 1.0 - s[3] / 255.0;
                            let r = (s[0] + dr * k).min(255.0) as u32;
                            let g = (s[1] + dg * k).min(255.0) as u32;
                            let b = (s[2] + db * k).min(255.0) as u32;
                            let a = (s[3] + da * k).min(255.0) as u32;
                            *d = (a << 24) | (r << 16) | (g << 8) | b;
                        }
                    }
                    e[0] += ex[0];
                    e[1] += ex[1];
                    e[2] += ex[2];
                }
            }
        }
    }
}

/// Premultiplied BGRA -> straight RGBA bytes (for PNG previews).
#[allow(dead_code)]
pub fn to_rgba(buf: &[u32]) -> Vec<u8> {
    let mut o = Vec::with_capacity(buf.len() * 4);
    for &p in buf {
        let a = (p >> 24) as f32;
        let un = |c: u32| if a > 0.0 { ((c as f32) * 255.0 / a).min(255.0) as u8 } else { 0 };
        o.extend_from_slice(&[un((p >> 16) & 0xFF), un((p >> 8) & 0xFF), un(p & 0xFF), a as u8]);
    }
    o
}
