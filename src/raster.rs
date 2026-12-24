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
    px: Texels,
}

/// The font atlas is white coverage (premultiplied: r = g = b = a), so it is kept at one
/// byte per texel; anything with colour keeps full RGBA.
enum Texels {
    Gray(Vec<u8>),
    Rgba(Vec<[u8; 4]>),
}

impl Tex {
    #[inline]
    fn at(&self, i: usize) -> [u8; 4] {
        match &self.px {
            Texels::Gray(v) => {
                let a = v[i];
                [a, a, a, a]
            }
            Texels::Rgba(v) => v[i],
        }
    }

    fn to_rgba(&mut self) {
        if let Texels::Gray(v) = &self.px {
            self.px = Texels::Rgba(v.iter().map(|&a| [a, a, a, a]).collect());
        }
    }
}

fn gray(c: &egui::Color32) -> bool {
    let [r, g, b, a] = c.to_array();
    r == a && g == a && b == a
}

/// Pixel rectangle `[x0, y0, x1, y1)`.
pub type PxRect = [usize; 4];

#[derive(Default)]
pub struct Raster {
    tex: HashMap<TextureId, Tex>,
    pub w: usize,
    pub h: usize,
    pub buf: Vec<u32>,
    pool: Option<Pool>,
}

/// Below this many pixels to fill, one thread is faster than handing out bands.
const PAR_MIN: usize = 120_000;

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
        let src = img.pixels();
        let all_gray = src.iter().all(gray);
        match d.pos {
            None => {
                let px = if all_gray { Texels::Gray(src.iter().map(|c| c.a()).collect()) } else { Texels::Rgba(src.iter().map(|c| c.to_array()).collect()) };
                self.tex.insert(id, Tex { w, h, px });
            }
            Some([x0, y0]) => {
                if let Some(t) = self.tex.get_mut(&id) {
                    if !all_gray {
                        t.to_rgba();
                    }
                    let tw = t.w;
                    for y in 0..h {
                        let dst = (y0 + y) * tw + x0;
                        let row = &src[y * w..y * w + w];
                        match &mut t.px {
                            Texels::Gray(v) if dst + w <= v.len() => {
                                for (o, c) in v[dst..dst + w].iter_mut().zip(row) {
                                    *o = c.a();
                                }
                            }
                            Texels::Rgba(v) if dst + w <= v.len() => {
                                for (o, c) in v[dst..dst + w].iter_mut().zip(row) {
                                    *o = c.to_array();
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    /// Texels held for all textures (diagnostics).
    #[allow(dead_code)]
    pub fn tex_pixels(&self) -> usize {
        self.tex.values().map(|t| t.w * t.h).sum()
    }

    /// Release the frame buffer and the worker threads (window hidden or idle).
    pub fn release(&mut self) {
        self.buf = Vec::new();
        self.w = 0;
        self.h = 0;
        self.pool = None;
    }

    /// Let the worker threads go; they come back on the next large repaint.
    pub fn release_workers(&mut self) {
        self.pool = None;
    }

    /// Rasterize `prims` into the frame. `dirty` limits the work to one pixel rectangle
    /// (everything outside keeps last frame's pixels); `None` repaints the whole frame.
    /// Returns the rectangle actually repainted.
    pub fn paint(&mut self, w: usize, h: usize, ppp: f32, prims: &[ClippedPrimitive], dirty: Option<PxRect>) -> PxRect {
        let mut dirty = dirty;
        if self.w != w || self.h != h || self.buf.len() != w * h {
            let shrink = w * h < self.buf.capacity() / 2;
            self.w = w;
            self.h = h;
            self.buf.clear();
            self.buf.resize(w * h, 0);
            if shrink {
                self.buf.shrink_to_fit();
            }
            dirty = None;
        }
        let [x0, y0, x1, y1] = match dirty {
            Some([a, b, c, d]) => [a.min(w), b.min(h), c.min(w), d.min(h)],
            None => [0, 0, w, h],
        };
        if x0 >= x1 || y0 >= y1 {
            return [0, 0, 0, 0];
        }
        for y in y0..y1 {
            self.buf[y * w + x0..y * w + x1].fill(0);
        }
        let area = (x1 - x0) * (y1 - y0);
        let threads = if area < PAR_MIN { 1 } else { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 4) };
        let clip = [x0 as i32, x1 as i32];
        if threads == 1 {
            fill_band(&mut self.buf[y0 * w..y1 * w], w, y0, y1, clip, ppp, prims, &self.tex);
            return [x0, y0, x1, y1];
        }
        let pool = self.pool.get_or_insert_with(|| Pool::new(threads - 1));
        let band = (y1 - y0).div_ceil(pool.workers.len() + 1);
        let base = self.buf.as_mut_ptr();
        let mut sent = 0;
        // hand the lower bands to the workers and fill the first one here
        let first_end = (y0 + band).min(y1);
        let mut ya = first_end;
        for wk in &pool.workers {
            if ya >= y1 {
                break;
            }
            let yb = (ya + band).min(y1);
            let job = Job { buf: unsafe { base.add(ya * w) }, w, y0: ya, y1: yb, clip, ppp, prims: prims as *const _, tex: &self.tex as *const _ };
            if wk.send(job).is_ok() {
                sent += 1;
            }
            ya = yb;
        }
        fill_band(unsafe { std::slice::from_raw_parts_mut(base.add(y0 * w), (first_end - y0) * w) }, w, y0, first_end, clip, ppp, prims, &self.tex);
        for _ in 0..sent {
            let _ = pool.done.recv();
        }
        [x0, y0, x1, y1]
    }
}

/// One band of rows for a worker. The pointers stay valid because `paint` waits for every
/// job to report back before it returns, and the bands never overlap.
struct Job {
    buf: *mut u32,
    w: usize,
    y0: usize,
    y1: usize,
    clip: [i32; 2],
    ppp: f32,
    prims: *const [ClippedPrimitive],
    tex: *const HashMap<TextureId, Tex>,
}
unsafe impl Send for Job {}

/// Persistent raster workers: started once, parked between frames.
struct Pool {
    workers: Vec<std::sync::mpsc::Sender<Job>>,
    done: std::sync::mpsc::Receiver<()>,
}

impl Pool {
    fn new(n: usize) -> Self {
        let (done_tx, done) = std::sync::mpsc::channel();
        let workers = (0..n)
            .filter_map(|_| {
                let (tx, rx) = std::sync::mpsc::channel::<Job>();
                let done_tx = done_tx.clone();
                std::thread::Builder::new()
                    .stack_size(256 * 1024)
                    .spawn(move || {
                        while let Ok(j) = rx.recv() {
                            let out = unsafe { std::slice::from_raw_parts_mut(j.buf, (j.y1 - j.y0) * j.w) };
                            fill_band(out, j.w, j.y0, j.y1, j.clip, j.ppp, unsafe { &*j.prims }, unsafe { &*j.tex });
                            let _ = done_tx.send(());
                        }
                    })
                    .ok()
                    .map(|_| tx)
            })
            .collect();
        Self { workers, done }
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
    let p = |x: usize, y: usize| t.at(y * t.w + x);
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

/// Fill rows y0..y1, columns clip[0]..clip[1] of the image; `out` holds exactly those rows.
#[allow(clippy::too_many_arguments)]
fn fill_band(out: &mut [u32], w: usize, y0: usize, y1: usize, clip_x: [i32; 2], ppp: f32, prims: &[ClippedPrimitive], tex: &HashMap<TextureId, Tex>) {
    for p in prims {
        let Primitive::Mesh(m) = &p.primitive else { continue };
        let clip = p.clip_rect;
        let cx0 = ((clip.min.x * ppp).round().max(0.0) as i32).max(clip_x[0]);
        let cy0 = ((clip.min.y * ppp).round().max(0.0) as i32).max(y0 as i32);
        let cx1 = ((clip.max.x * ppp).round() as i32).min(w as i32).min(clip_x[1]);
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
            // one colour over the whole triangle: blend in integers
            let flat = match (flat_col, flat_tex) {
                (true, Some(tx)) => {
                    let q = |k: usize| (c[0][k] * tx[k]).round().clamp(0.0, 255.0) as u32;
                    Some((q(0), q(1), q(2), q(3)))
                }
                _ => None,
            };
            if flat.is_some_and(|f| f == (0, 0, 0, 0)) {
                continue;
            }

            for (ry, py) in (miny..maxy).enumerate() {
                let row = &mut out[(py as usize - y0) * w..(py as usize - y0 + 1) * w];
                let mut e = [e00[0] + ey[0] * ry as i64, e00[1] + ey[1] * ry as i64, e00[2] + ey[2] * ry as i64];
                for px in minx..maxx {
                    if e[0] + bias[0] >= 0 && e[1] + bias[1] >= 0 && e[2] + bias[2] >= 0 {
                        if let Some((sr, sg, sb, sa)) = flat {
                            let d = &mut row[px as usize];
                            if sa == 255 {
                                *d = (255 << 24) | (sr << 16) | (sg << 8) | sb;
                            } else {
                                let k = 255 - sa;
                                let m = |dc: u32, sc: u32| (sc + (dc * k + 127) / 255).min(255);
                                let (dr, dg, db, da) = ((*d >> 16) & 0xFF, (*d >> 8) & 0xFF, *d & 0xFF, *d >> 24);
                                *d = (m(da, sa) << 24) | (m(dr, sr) << 16) | (m(dg, sg) << 8) | m(db, sb);
                            }
                            e[0] += ex[0];
                            e[1] += ex[1];
                            e[2] += ex[2];
                            continue;
                        }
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
