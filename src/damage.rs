//! Frame-to-frame damage from egui's shape list.
//!
//! egui repaints the whole UI every pass; most passes change a few shapes (a hover tint, a
//! ticking digit) or none at all (the pointer moved over nothing interactive). Comparing the
//! shape list with the previous one gives the region that actually changed, so the
//! rasterizer can skip the frame or redo only that part.

use egui::epaint::ClippedShape;
use egui::Rect;

#[derive(Default)]
pub struct Damage {
    prev: Vec<ClippedShape>,
    valid: bool,
}

/// Anti-aliasing feathers about a pixel beyond a shape's geometry.
const MARGIN: f32 = 2.0;

fn bounds(s: &ClippedShape) -> Rect {
    let r = s.shape.visual_bounding_rect();
    if !r.is_positive() {
        return Rect::NOTHING;
    }
    r.expand(MARGIN).intersect(s.clip_rect.expand(MARGIN))
}

impl Damage {
    /// Forget the last frame: the next diff reports the whole screen.
    pub fn invalidate(&mut self) {
        self.valid = false;
        self.prev = Vec::new();
    }

    /// Region (in points) that differs from the previous frame; `None` when nothing changed.
    pub fn diff(&mut self, shapes: &[ClippedShape], screen: Rect) -> Option<Rect> {
        let full = !self.valid;
        let mut dmg = Rect::NOTHING;
        if !full {
            let (a, b) = (&self.prev[..], shapes);
            let mut p = 0;
            while p < a.len() && p < b.len() && a[p] == b[p] {
                p += 1;
            }
            let mut s = 0;
            while s < a.len() - p && s < b.len() - p && a[a.len() - 1 - s] == b[b.len() - 1 - s] {
                s += 1;
            }
            let (am, bm) = (&a[p..a.len() - s], &b[p..b.len() - s]);
            if am.len() == bm.len() {
                for (x, y) in am.iter().zip(bm) {
                    if x != y {
                        dmg = dmg.union(bounds(x)).union(bounds(y));
                    }
                }
            } else {
                for x in am.iter().chain(bm) {
                    dmg = dmg.union(bounds(x));
                }
            }
        }
        self.prev.clear();
        self.prev.extend_from_slice(shapes);
        if self.prev.capacity() > self.prev.len() * 4 + 64 {
            self.prev.shrink_to(self.prev.len() * 2);
        }
        self.valid = true;
        if full {
            return Some(screen);
        }
        let d = dmg.intersect(screen);
        d.is_positive().then_some(d)
    }

    /// Drop the remembered frame's spare capacity (idle).
    pub fn shrink(&mut self) {
        self.prev.shrink_to_fit();
    }
}

/// Shapes that touch `r` (everything else is left as last painted).
pub fn touching(shapes: Vec<ClippedShape>, r: Rect) -> Vec<ClippedShape> {
    shapes.into_iter().filter(|s| bounds(s).intersects(r)).collect()
}

/// Points rect -> pixel rect, rounded outward and clamped to the frame.
pub fn to_px(r: Rect, ppp: f32, w: usize, h: usize) -> [usize; 4] {
    let lo = |v: f32, m: usize| ((v * ppp).floor().max(0.0) as usize).min(m);
    let hi = |v: f32, m: usize| ((v * ppp).ceil().max(0.0) as usize).min(m);
    [lo(r.min.x, w), lo(r.min.y, h), hi(r.max.x, w), hi(r.max.y, h)]
}
