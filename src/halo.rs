//! Edge masks drawn only *outside* text glyphs, so a translucent fill never shows an outline
//! through it. Glyph coverage is read from the font atlas (cached per glyph), placed exactly as
//! the tessellator places it, dilated, box-blurred, multiplied by (1 - coverage) and uploaded
//! as a texture. Rebuilt only when the glyph layout or edge shape changes. Works the same in
//! the CPU and GL renderers.

use egui::{Align2, Color32, ColorImage, FontId, Painter, Pos2, Rect, TextureHandle, TextureOptions, Vec2};
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// Edge shape in physical pixels.
#[derive(Clone, Copy)]
pub struct Edge {
    /// dilation radius
    pub radius: f32,
    /// box-blur radius (two passes)
    pub blur: f32,
}

struct Slot {
    key: u64,
    tex: Option<TextureHandle>,
    rect: Rect,
}

#[derive(Default)]
struct Cache {
    glyphs: HashMap<[u16; 4], Vec<u8>>,
    fill: f32,
    slots: HashMap<u8, Slot>,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

/// One glyph quad: target pixel origin and atlas texel rect.
struct Quad {
    x: i32,
    y: i32,
    uv: [u16; 4],
}

fn quads(p: &Painter, parts: &[(String, FontId, Pos2)], ppp: f32) -> Vec<Quad> {
    let mut out = Vec::new();
    for (text, font, anchor) in parts {
        let g = p.layout_no_wrap(text.clone(), font.clone(), Color32::WHITE);
        let min = Align2::CENTER_CENTER.anchor_size(*anchor, g.size()).min;
        // the tessellator puts the galley on a physical pixel
        let gpos = Pos2::new((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        for row in &g.rows {
            let rp = gpos + row.pos.to_vec2();
            for q in row.visuals.mesh.vertices.chunks_exact(4) {
                let (a, d) = (q[0], q[3]);
                let uv = [a.uv.x as u16, a.uv.y as u16, d.uv.x as u16, d.uv.y as u16];
                if uv[2] <= uv[0] || uv[3] <= uv[1] {
                    continue;
                }
                let at = (rp + a.pos.to_vec2()) * ppp;
                out.push(Quad { x: at.x.round() as i32, y: at.y.round() as i32, uv });
            }
        }
    }
    out
}

/// Weighted max over a disk: a dilation with an anti-aliased rim of fractional radius.
fn dilate(src: &[f32], w: usize, h: usize, r: f32) -> Vec<f32> {
    let n = (r + 1.0).ceil() as i32;
    let mut taps = Vec::new();
    for dy in -n..=n {
        for dx in -n..=n {
            let k = (r + 0.5 - ((dx * dx + dy * dy) as f32).sqrt()).clamp(0.0, 1.0);
            if k > 0.0 {
                taps.push((dx, dy, k));
            }
        }
    }
    let mut out = vec![0.0f32; w * h];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let mut m = 0.0f32;
            for &(dx, dy, k) in &taps {
                let (sx, sy) = (x + dx, y + dy);
                if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h {
                    let v = src[sy as usize * w + sx as usize] * k;
                    if v > m {
                        m = v;
                        if m >= 1.0 {
                            break;
                        }
                    }
                }
            }
            out[y as usize * w + x as usize] = m;
        }
    }
    out
}

/// Separable box blur, radius r (fractional radius blends the outer taps).
fn blur(v: &mut [f32], w: usize, h: usize, r: f32) {
    let n = r.ceil() as i32;
    let edge = r - (n - 1) as f32;
    let norm = 1.0 / (2.0 * (n - 1) as f32 + 1.0 + 2.0 * edge);
    let mut tmp = vec![0.0f32; v.len()];
    for pass in 0..2 {
        let (len, lines, stride, step) = if pass == 0 { (w, h, w, 1) } else { (h, w, 1, w) };
        for l in 0..lines {
            let base = l * stride;
            for i in 0..len as i32 {
                let mut s = 0.0;
                for d in -n..=n {
                    let j = i + d;
                    if j >= 0 && (j as usize) < len {
                        let k = if d.abs() == n { edge } else { 1.0 };
                        s += v[base + j as usize * step] * k;
                    }
                }
                tmp[base + i as usize * step] = s * norm;
            }
        }
        v.copy_from_slice(&tmp);
    }
}

/// Paints the edge of `parts` (each text laid out on one line, centred on its anchor) in
/// `color`. `slot` names the cached texture (one per text block on screen).
pub fn paint(p: &Painter, slot: u8, parts: &[(String, FontId, Pos2)], edge: Edge, color: Color32) {
    if color.a() == 0 || edge.radius <= 0.0 {
        return;
    }
    let ctx = p.ctx().clone();
    let ppp = ctx.pixels_per_point();
    let qs = quads(p, parts, ppp);
    if qs.is_empty() {
        return;
    }
    let x0 = qs.iter().map(|q| q.x).min().unwrap();
    let y0 = qs.iter().map(|q| q.y).min().unwrap();
    let mut hs = std::collections::hash_map::DefaultHasher::new();
    for q in &qs {
        (q.x - x0, q.y - y0, q.uv).hash(&mut hs);
    }
    ((edge.radius * 4.0) as i32, (edge.blur * 4.0) as i32).hash(&mut hs);
    let key = hs.finish();
    let m = (edge.radius + 2.0 * edge.blur + 2.0).ceil() as i32;

    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let fill = ctx.fonts(|f| f.font_atlas_fill_ratio());
        if fill < c.fill {
            // atlas was reset: texel rects now mean other glyphs
            c.glyphs.clear();
        }
        c.fill = fill;
        let fresh = c.slots.get(&slot).is_some_and(|s| s.key == key && s.tex.is_some());
        if !fresh {
            if qs.iter().any(|q| !c.glyphs.contains_key(&q.uv)) {
                let img = ctx.fonts(|f| f.image());
                let iw = img.size()[0];
                for q in &qs {
                    c.glyphs.entry(q.uv).or_insert_with(|| {
                        let [u0, v0, u1, v1] = q.uv.map(|v| v as usize);
                        let mut a = Vec::with_capacity((u1 - u0) * (v1 - v0));
                        for y in v0..v1 {
                            a.extend(img.pixels()[y * iw + u0..y * iw + u1].iter().map(|p| p.a()));
                        }
                        a
                    });
                }
            }
            let x1 = qs.iter().map(|q| q.x + (q.uv[2] - q.uv[0]) as i32).max().unwrap();
            let y1 = qs.iter().map(|q| q.y + (q.uv[3] - q.uv[1]) as i32).max().unwrap();
            let (w, h) = ((x1 - x0 + 2 * m) as usize, (y1 - y0 + 2 * m) as usize);
            let mut cov = vec![0.0f32; w * h];
            for q in &qs {
                let g = &c.glyphs[&q.uv];
                let gw = (q.uv[2] - q.uv[0]) as usize;
                let (ox, oy) = ((q.x - x0 + m) as usize, (q.y - y0 + m) as usize);
                for (i, &a) in g.iter().enumerate() {
                    let o = (oy + i / gw) * w + ox + i % gw;
                    cov[o] = cov[o].max(a as f32 / 255.0);
                }
            }
            let mut e = dilate(&cov, w, h, edge.radius);
            if edge.blur > 0.0 {
                blur(&mut e, w, h, edge.blur);
            }
            let px: Vec<Color32> = e.iter().zip(&cov).map(|(&d, &g)| Color32::from_white_alpha((d * (1.0 - g) * 255.0).round().clamp(0.0, 255.0) as u8)).collect();
            let img = ColorImage::new([w, h], px);
            let rect = Rect::from_min_size(Pos2::new((x0 - m) as f32 / ppp, (y0 - m) as f32 / ppp), Vec2::new(w as f32, h as f32) / ppp);
            let s = c.slots.entry(slot).or_insert(Slot { key: 0, tex: None, rect });
            match &mut s.tex {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => s.tex = Some(ctx.load_texture(format!("halo{slot}"), img, TextureOptions::LINEAR)),
            }
            s.key = key;
            s.rect = rect;
        }
        let s = &c.slots[&slot];
        // same glyph layout at another place: reuse the mask, moved by whole pixels
        let rect = Rect::from_min_size(Pos2::new((x0 - m) as f32 / ppp, (y0 - m) as f32 / ppp), s.rect.size());
        if let Some(t) = &s.tex {
            p.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), color);
        }
    });
}

/// Drops the cached glyphs and masks; they are rebuilt on the next paint.
pub fn release() {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.slots.clear();
        c.glyphs.clear();
    });
}
