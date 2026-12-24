//! "Liquid glass" without shaders. What makes a surface read as glass is mostly at the
//! edge, not in the body:
//!   * the centre stays clear (almost no fill, no milky gradient),
//!   * a bezel band just inside the outline catches light (brighter, fading inward),
//!   * a razor-thin specular rim: strong where the edge faces the light (top-left),
//!     a softer catch on the opposite edge (bottom-right), nearly nothing on the sides,
//!   * a hint of thickness (light hairline inside the lit edge, dark one inside the far edge),
//!   * a faint caustic pooled on the far side, and pointer light / press bloom (`Touch`),
//!   * a very soft, low shadow so it floats without looking heavy.
//! Everything here is a few vertex-coloured triangle strips; the blur of the desktop
//! comes from the OS backdrop (Acrylic), which costs this process nothing.

use egui::{epaint::Mesh, Color32, Id, Painter, Pos2, Rect, Shape, Ui, Vec2};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

const LIGHT: Vec2 = Vec2::new(-0.55, -0.83); // light from the upper left

/// Points around a rounded rectangle with a fixed number of points per corner,
/// so an inset copy lines up vertex-for-vertex.
///
/// Corners are "continuous" (a superellipse quarter):
/// the curve eases out of the straight edge instead of switching abruptly into a circle,
/// so there is no visible kink where side and corner meet. To keep the same apparent
/// roundness the curve starts a little further along the edge. Pills stay circular.
pub fn rrect_n(r: Rect, rad: f32, seg: usize) -> Vec<Pos2> {
    let half = r.width().min(r.height()) * 0.5;
    let rad = rad.min(half).max(0.0);
    let pill = rad >= half - 0.5;
    let (ext, e) = if pill { (rad, 1.0) } else { ((rad * 1.3).min(half), 2.0 / 3.4) };
    let corners = [
        (Pos2::new(r.left() + ext, r.top() + ext), PI),
        (Pos2::new(r.right() - ext, r.top() + ext), PI * 1.5),
        (Pos2::new(r.right() - ext, r.bottom() - ext), 0.0),
        (Pos2::new(r.left() + ext, r.bottom() - ext), FRAC_PI_2),
    ];
    let mut pts = Vec::with_capacity((seg + 1) * 4);
    for (c, a0) in corners {
        for i in 0..=seg {
            let a = a0 + FRAC_PI_2 * i as f32 / seg as f32;
            let (x, y) = (a.cos(), a.sin());
            let (x, y) = if pill { (x, y) } else { (x.signum() * x.abs().powf(e), y.signum() * y.abs().powf(e)) };
            pts.push(Pos2::new(c.x + ext * x, c.y + ext * y));
        }
    }
    pts
}

pub fn rrect_points(r: Rect, rad: f32) -> Vec<Pos2> {
    rrect_n(r, rad, ((rad * 0.6) as usize).clamp(4, 16))
}

pub fn circle_points(c: Pos2, rad: f32) -> Vec<Pos2> {
    circle_points_n(c, rad, ((rad * 1.2) as usize).clamp(32, 96))
}

/// Circle with an explicit point count (an inset ring must match its outer ring).
pub fn circle_points_n(c: Pos2, rad: f32, n: usize) -> Vec<Pos2> {
    (0..n)
        .map(|i| {
            let a = -FRAC_PI_2 + TAU * i as f32 / n as f32;
            Pos2::new(c.x + rad * a.cos(), c.y + rad * a.sin())
        })
        .collect()
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    crate::widgets::lerp_color(a, b, t)
}

/// Convex polygon filled with a vertical gradient (top colour -> bottom colour).
pub fn fill_vgrad(p: &Painter, pts: &[Pos2], top: Color32, bottom: Color32) {
    if pts.len() < 3 {
        return;
    }
    let (y0, y1) = pts.iter().fold((f32::MAX, f32::MIN), |(a, b), q| (a.min(q.y), b.max(q.y)));
    let h = (y1 - y0).max(1.0);
    let c = pts.iter().fold(Vec2::ZERO, |acc, q| acc + q.to_vec2()) / pts.len() as f32;
    let mut m = Mesh::default();
    let col = |y: f32| lerp(top, bottom, (y - y0) / h);
    m.colored_vertex(c.to_pos2(), col(c.y));
    for q in pts {
        m.colored_vertex(*q, col(q.y));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        m.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(m));
}

// ---------------------------------------------------------------- touch

/// How a piece of glass is being touched right now. Everything is smoothed or spring-driven
/// so the surface reacts like a physical thing, and it all settles to exact rest values so
/// nothing repaints once the pointer is gone.
#[derive(Clone, Copy, Debug)]
pub struct Touch {
    /// 0..1, pointer over the glass
    pub hover: f32,
    /// spring toward 1 while held; it overshoots a little below 0 after release
    pub press: f32,
    /// 0..1 light blooming from the press point
    pub glow: f32,
    /// smoothed pointer position (meaningful while hover > 0)
    pub light: Pos2,
    /// where the last press landed
    pub at: Pos2,
}

impl Default for Touch {
    fn default() -> Self {
        Self { hover: 0.0, press: 0.0, glow: 0.0, light: Pos2::ZERO, at: Pos2::ZERO }
    }
}

impl Touch {
    /// Uniform squish factor (1 at rest, ~0.95 held, a hair over 1 on the rebound).
    pub fn scale(&self) -> f32 {
        1.0 - 0.05 * self.press
    }
    /// Squish with a slight sideways bulge: (x, y) scale.
    pub fn squish(&self) -> (f32, f32) {
        (1.0 - 0.035 * self.press, 1.0 - 0.06 * self.press)
    }
    fn active(&self) -> bool {
        self.hover > 0.0 || self.glow > 0.0
    }
}

#[derive(Clone, Copy, Default)]
struct TouchState {
    t: Touch,
    vel: f32,
    down: bool,
    init: bool,
}

/// Advance the touch state of the glass `id` covering `rect`. Call once per frame.
pub fn touch(ui: &Ui, id: Id, hovered: bool, down: bool) -> Touch {
    let key = id.with("touch");
    let mut st: TouchState = ui.data(|d| d.get_temp(key)).unwrap_or_default();
    let dt = ui.input(|i| i.unstable_dt).clamp(0.001, 0.05);
    let ptr = ui.input(|i| i.pointer.latest_pos());
    let mut busy = false;
    let t = &mut st.t;

    // hover amount and the light that follows the pointer
    let ht = hovered as u8 as f32;
    if let (true, Some(p)) = (hovered, ptr) {
        if !st.init || t.hover < 0.02 {
            t.light = p;
        } else {
            let k = 1.0 - (-dt * 24.0).exp();
            let next = t.light + (p - t.light) * k;
            if (p - next).length() > 0.25 {
                busy = true;
                t.light = next;
            } else {
                t.light = p;
            }
        }
    }
    st.init = true;
    t.hover += (ht - t.hover) * (1.0 - (-dt * 14.0).exp());
    if (t.hover - ht).abs() < 0.004 {
        t.hover = ht;
    } else {
        busy = true;
    }

    // press: a spring that is quick and firm going in, bouncy coming back
    if down && !st.down {
        t.at = ptr.unwrap_or(t.light);
        t.light = t.at;
    }
    st.down = down;
    let target = down as u8 as f32;
    let (k, zeta) = if down { (620.0f32, 0.8f32) } else { (330.0, 0.42) };
    let c = 2.0 * zeta * k.sqrt();
    let mut left = dt;
    while left > 0.0 {
        let h = left.min(1.0 / 240.0);
        let a = k * (target - t.press) - c * st.vel;
        st.vel += a * h;
        t.press += st.vel * h;
        left -= h;
    }
    if (t.press - target).abs() < 0.002 && st.vel.abs() < 0.02 {
        t.press = target;
        st.vel = 0.0;
    } else {
        busy = true;
    }
    let gt = target;
    let rate = if down { 22.0 } else { 5.0 };
    t.glow += (gt - t.glow) * (1.0 - (-dt * rate).exp());
    if (t.glow - gt).abs() < 0.004 {
        t.glow = gt;
    } else {
        busy = true;
    }
    let out = *t;
    ui.data_mut(|d| d.insert_temp(key, st));
    if busy {
        ui.ctx().request_repaint();
    }
    out
}

/// Scale points about `c`.
pub fn scale_pts(pts: &mut [Pos2], c: Pos2, sx: f32, sy: f32) {
    for q in pts {
        *q = Pos2::new(c.x + (q.x - c.x) * sx, c.y + (q.y - c.y) * sy);
    }
}

/// Re-sample a closed outline so no edge is longer than `step` (straight sides otherwise
/// carry only two vertices, and per-vertex lighting would smear across them).
fn resample(pts: &[Pos2], step: f32) -> Vec<Pos2> {
    let n = pts.len();
    let mut out = Vec::with_capacity(n * 2);
    for i in 0..n {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        let k = (((b - a).length() / step).ceil() as usize).max(1);
        for j in 0..k {
            out.push(a + (b - a) * (j as f32 / k as f32));
        }
    }
    out
}

/// Same, for an outer/inner pair that must stay vertex-for-vertex aligned.
fn resample_pair(outer: &[Pos2], inner: &[Pos2], step: f32) -> (Vec<Pos2>, Vec<Pos2>) {
    let n = outer.len().min(inner.len());
    let (mut o, mut i2) = (Vec::with_capacity(n * 2), Vec::with_capacity(n * 2));
    for i in 0..n {
        let j = (i + 1) % n;
        let k = (((outer[j] - outer[i]).length() / step).ceil() as usize).max(1);
        for s in 0..k {
            let f = s as f32 / k as f32;
            o.push(outer[i] + (outer[j] - outer[i]) * f);
            i2.push(inner[i] + (inner[j] - inner[i]) * f);
        }
    }
    (o, i2)
}

/// Soft light pooled around `at`, clipped to the convex outline `pts`: concentric copies of
/// the outline shrinking to the centre, each vertex lit by its distance to `at`.
pub fn spot(p: &Painter, pts: &[Pos2], center: Pos2, at: Pos2, radius: f32, col: Color32) {
    if col.a() == 0 || pts.len() < 3 || radius <= 0.5 {
        return;
    }
    let ring = resample(pts, (radius * 0.3).clamp(3.0, 14.0));
    let n = ring.len();
    let rings = 10usize;
    let mut m = Mesh::default();
    let mut lit = Vec::with_capacity(n * (rings + 1));
    for k in 0..=rings {
        let s = 1.0 - k as f32 / rings as f32;
        for q in &ring {
            let v = center + (*q - center) * s;
            let d = (v - at).length() / radius;
            let f = (1.0 - d * d).max(0.0);
            let f = f * f;
            lit.push(f > 0.0);
            m.colored_vertex(v, col.gamma_multiply(f));
        }
    }
    for k in 0..rings {
        for i in 0..n {
            let j = (i + 1) % n;
            let (a, b, c, d) = (k * n + i, k * n + j, (k + 1) * n + i, (k + 1) * n + j);
            if lit[a] || lit[b] || lit[c] || lit[d] {
                m.add_triangle(a as u32, b as u32, c as u32);
                m.add_triangle(b as u32, d as u32, c as u32);
            }
        }
    }
    if !m.indices.is_empty() {
        p.add(Shape::mesh(m));
    }
}

/// How much light an edge facing `dir` (outward normal) catches: a strong key on the
/// lit side, a dimmer catch on the far side, a faint line everywhere else.
fn catch(dir: Vec2, key: f32, back: f32, base: f32) -> f32 {
    let d = dir.dot(LIGHT);
    let k = (d.max(0.0)).powf(2.0) * key;
    let b = ((-d).max(0.0)).powf(3.0) * back;
    (base + k + b).min(1.0)
}

/// A point light (the pointer) near the edge: (position, amount, reach).
type Near = Option<(Pos2, f32, f32)>;

fn near(q: Pos2, l: Near) -> f32 {
    match l {
        Some((at, amt, reach)) if amt > 0.0 => {
            let d = (q - at).length() / reach;
            amt * (-d * d).exp()
        }
        _ => 0.0,
    }
}

/// Thin outline whose brightness follows the light.
pub fn rim(p: &Painter, pts: &[Pos2], center: Pos2, width: f32, hi: Color32, lo: Color32) {
    rim_lit(p, pts, center, width, hi, lo, None);
}

/// Outline lit by the key light and, when given, by the pointer close to it.
pub fn rim_lit(p: &Painter, pts: &[Pos2], center: Pos2, width: f32, hi: Color32, lo: Color32, l: Near) {
    let owned;
    let pts = if l.is_some() {
        owned = resample(pts, 5.0);
        &owned[..]
    } else {
        pts
    };
    let n = pts.len();
    let mut m = Mesh::default();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let mid = Pos2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
        let e = near(mid, l);
        let k = (catch((mid - center).normalized(), 1.0, 0.55, 0.0) + e).min(1.0);
        let col = lerp(lo, hi, k);
        let t = (b - a).normalized();
        let nrm = Vec2::new(-t.y, t.x) * (width * (0.5 + 0.5 * e.min(1.0)));
        let base = m.vertices.len() as u32;
        m.colored_vertex(a + nrm, col);
        m.colored_vertex(a - nrm, col);
        m.colored_vertex(b + nrm, col);
        m.colored_vertex(b - nrm, col);
        m.add_triangle(base, base + 1, base + 2);
        m.add_triangle(base + 1, base + 3, base + 2);
    }
    p.add(Shape::mesh(m));
}

/// The bezel: a band just inside the outline that brightens toward the edge,
/// strongest where the edge faces the light. This is the "thick glass" cue.
fn bezel(p: &Painter, outer: &[Pos2], inner: &[Pos2], center: Pos2, strength: f32, tint: Option<Color32>, l: Near) {
    let (o2, i2);
    let (outer, inner) = if l.is_some() {
        (o2, i2) = resample_pair(outer, inner, 6.0);
        (&o2[..], &i2[..])
    } else {
        (outer, inner)
    };
    let n = outer.len().min(inner.len());
    let mut m = Mesh::default();
    for i in 0..n {
        let dir = (outer[i] - center).normalized();
        let k = catch(dir, 1.0, 0.7, 0.12) + near(outer[i], l) * 0.9;
        let mut c = Color32::from_white_alpha((strength * k).min(255.0) as u8);
        if let Some(t) = tint {
            c = lerp(c, t.gamma_multiply((k * 0.9).min(1.0)), 0.5);
        }
        m.colored_vertex(outer[i], c);
        m.colored_vertex(inner[i], Color32::TRANSPARENT);
    }
    for i in 0..n as u32 {
        let j = (i + 1) % n as u32;
        m.add_triangle(2 * i, 2 * i + 1, 2 * j);
        m.add_triangle(2 * i + 1, 2 * j + 1, 2 * j);
    }
    p.add(Shape::mesh(m));
}

/// Two hairlines just inside the edge: light along the lit (upper-left) inner edge, dark
/// along the far (lower-right) one. Together they read as a pane with real thickness.
fn inner_lines(p: &Painter, pts: &[Pos2], center: Pos2, light_a: f32, dark_a: f32) {
    let n = pts.len();
    let mut m = Mesh::default();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let mid = Pos2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
        let dir = (mid - center).normalized();
        let d = dir.dot(LIGHT);
        let col = if d > 0.05 {
            Color32::from_white_alpha((light_a * d.powf(1.5)) as u8)
        } else if d < -0.05 {
            Color32::from_black_alpha((dark_a * (-d).powf(2.0)) as u8)
        } else {
            continue;
        };
        if col.a() < 2 {
            continue;
        }
        let inset = -dir * 1.7;
        let t = (b - a).normalized();
        let nrm = Vec2::new(-t.y, t.x) * 0.55;
        let base = m.vertices.len() as u32;
        m.colored_vertex(a + inset + nrm, col);
        m.colored_vertex(a + inset - nrm, col);
        m.colored_vertex(b + inset + nrm, col);
        m.colored_vertex(b + inset - nrm, col);
        m.add_triangle(base, base + 1, base + 2);
        m.add_triangle(base + 1, base + 3, base + 2);
    }
    p.add(Shape::mesh(m));
}

/// Light focused through the glass pools on the side away from the light (lower right).
fn caustic(p: &Painter, pts: &[Pos2], center: Pos2, size: f32, alpha: f32) {
    let at = center - LIGHT * (size * 0.5);
    spot(p, pts, center, at, size * 0.55, Color32::from_white_alpha(alpha as u8));
}

/// Pointer light on the surface and the bloom of a press.
fn sheen(p: &Painter, pts: &[Pos2], center: Pos2, size: f32, dark: bool, t: &Touch) {
    if !t.active() {
        return;
    }
    if t.hover > 0.0 {
        let a = t.hover * if dark { 62.0 } else { 130.0 };
        spot(p, pts, center, t.light, (size * 0.6).clamp(14.0, 120.0), Color32::from_white_alpha(a as u8));
    }
    if t.glow > 0.0 {
        let a = t.glow * if dark { 85.0 } else { 150.0 };
        spot(p, pts, center, t.at, (size * (0.7 + 0.4 * t.glow)).clamp(18.0, 170.0), Color32::from_white_alpha(a as u8));
    }
}

fn reach(size: f32) -> f32 {
    (size * 0.45).clamp(10.0, 60.0)
}

/// Very soft, low shadow: a few wide, faint layers. `lift` 1 = resting.
fn shadow_rrect_l(p: &Painter, r: Rect, rad: f32, strength: f32, lift: f32) {
    for i in 0..5 {
        let e = (2.0 + i as f32 * 3.0) * lift;
        let a = (strength * (1.0 - i as f32 / 5.0) * 4.5) as u8;
        let rr = r.translate(Vec2::new(0.0, (4.0 + i as f32) * lift)).expand(e);
        p.rect_filled(rr, (rad + e) as u8, Color32::from_black_alpha(a));
    }
}


fn shadow_circle_l(p: &Painter, c: Pos2, rad: f32, strength: f32, lift: f32) {
    for i in 0..5 {
        let e = (2.0 + i as f32 * 3.0) * lift;
        let a = (strength * (1.0 - i as f32 / 5.0) * 5.0) as u8;
        p.circle_filled(c + Vec2::new(0.0, (4.0 + i as f32) * lift), rad + e, Color32::from_black_alpha(a));
    }
}

/// Shadow lift for a touch: rises a little on hover, settles back down when pressed.
fn lift_of(t: &Touch) -> f32 {
    (1.0 + 0.4 * t.hover - 0.35 * t.press).max(0.5)
}

/// A clear glass pane.
pub fn panel(p: &Painter, r: Rect, rad: f32, dark: bool, lift: f32) {
    panel_t(p, r, rad, dark, lift, &Touch::default());
}

/// A clear glass pane that answers the pointer (light follows it, the near rim catches it,
/// a press blooms from the press point). Panes do not squish; callers shrink `r` if wanted.
pub fn panel_t(p: &Painter, r: Rect, rad: f32, dark: bool, lift: f32, t: &Touch) {
    if lift > 0.0 {
        shadow_rrect_l(p, r, rad, if dark { 0.6 } else { 0.35 } * lift, lift_of(t));
    }
    let seg = ((rad * 0.6) as usize).clamp(6, 16);
    let outer = rrect_n(r, rad, seg);
    let band = (rad * 0.62).clamp(5.0, 15.0);
    let inner = rrect_n(r.shrink(band), (rad - band).max(0.5), seg);
    // body: barely there
    let (top, bot) = if dark {
        (Color32::from_white_alpha(9), Color32::from_white_alpha(4))
    } else {
        (Color32::from_white_alpha(70), Color32::from_white_alpha(38))
    };
    fill_vgrad(p, &outer, top, bot);
    let size = r.width().min(r.height());
    caustic(p, &outer, r.center(), size, if dark { 9.0 } else { 26.0 });
    sheen(p, &outer, r.center(), size.max(r.width() * 0.5), dark, t);
    let l: Near = (t.hover > 0.0 || t.glow > 0.0).then(|| (t.light, t.hover * 0.8 + t.glow * 0.4, reach(size.max(80.0))));
    let boost = 1.0 + 0.25 * t.hover + 0.5 * t.glow;
    bezel(p, &outer, &inner, r.center(), if dark { 52.0 } else { 150.0 } * boost, None, l);
    inner_lines(p, &outer, r.center(), if dark { 70.0 } else { 200.0 }, if dark { 70.0 } else { 30.0 });
    let (hi, lo) = if dark {
        (Color32::from_white_alpha(190), Color32::from_white_alpha(16))
    } else {
        (Color32::from_white_alpha(255), Color32::from_white_alpha(90))
    };
    rim_lit(p, &outer, r.center(), 1.0, hi, lo, l);
}

/// A small glass pill/rounded rect for chips and menu rows: clear body `fill` (top, bottom),
/// bezel, pointer light and press squish.
pub fn pill(p: &Painter, r: Rect, rad: f32, dark: bool, fill: (Color32, Color32), tint: Option<Color32>, t: &Touch) {
    let c = r.center();
    let (sx, sy) = t.squish();
    let seg = ((rad * 0.6) as usize).clamp(5, 12);
    let mut outer = rrect_n(r, rad, seg);
    let band = (rad * 0.55).clamp(3.0, 9.0);
    let mut inner = rrect_n(r.shrink(band), (rad - band).max(0.5), seg);
    scale_pts(&mut outer, c, sx, sy);
    scale_pts(&mut inner, c, sx, sy);
    fill_vgrad(p, &outer, fill.0, fill.1);
    let size = r.width().min(r.height());
    sheen(p, &outer, c, r.width().max(size * 2.0) * 0.5, dark, t);
    let l: Near = (t.hover > 0.0 || t.glow > 0.0).then(|| (t.light, t.hover * 0.9 + t.glow * 0.5, reach(size * 1.6)));
    let boost = 1.0 + 0.4 * t.hover + 0.8 * t.glow;
    bezel(p, &outer, &inner, c, if dark { 40.0 } else { 120.0 } * boost, tint, l);
    inner_lines(p, &outer, c, if dark { 60.0 } else { 180.0 }, if dark { 60.0 } else { 22.0 });
    let (hi, lo) = if dark {
        (Color32::from_white_alpha(170), Color32::from_white_alpha(12))
    } else {
        (Color32::WHITE, Color32::from_black_alpha(14))
    };
    rim_lit(p, &outer, c, 1.0, hi, lo, l);
}


/// A clear glass lens (round button). `tint` colours only the bezel light, never the body.
pub fn orb_t(p: &Painter, c: Pos2, rad: f32, dark: bool, tint: Option<Color32>, t: &Touch) {
    let (sx, sy) = t.squish();
    let rad0 = rad;
    let rad = rad * sx;
    shadow_circle_l(p, c, rad, (if dark { 0.75 } else { 0.4 }) * (1.0 - 0.4 * t.press.max(0.0)), lift_of(t));
    let mut outer = circle_points(c, rad);
    let band = (rad * 0.38).clamp(3.5, 16.0);
    let mut inner = circle_points_n(c, rad - band, outer.len());
    let ry = sy / sx;
    scale_pts(&mut outer, c, 1.0, ry);
    scale_pts(&mut inner, c, 1.0, ry);
    let h = t.hover;
    let body = if dark { 10.0 + 8.0 * h } else { 58.0 + 30.0 * h };
    let (top, bot) = (Color32::from_white_alpha(body as u8), Color32::from_white_alpha((body * 0.5) as u8));
    let (top, bot) = match tint {
        Some(tc) => (lerp(top, tc.gamma_multiply(0.18), 0.5), lerp(bot, tc.gamma_multiply(0.10), 0.5)),
        None => (top, bot),
    };
    fill_vgrad(p, &outer, top, bot);
    caustic(p, &outer, c, rad * 2.0, if dark { 22.0 } else { 60.0 });
    sheen(p, &outer, c, rad0 * 1.6, dark, t);
    let l: Near = (t.hover > 0.0 || t.glow > 0.0).then(|| (t.light, t.hover * 0.9 + t.glow * 0.6, reach(rad * 2.0)));
    let boost = 1.0 + 0.35 * h + 0.9 * t.glow;
    bezel(p, &outer, &inner, c, if dark { 66.0 } else { 160.0 } * boost, tint, l);
    // a small sharp glint, like a window reflected in a droplet
    let g = c + Vec2::new(-rad * 0.38, -rad * 0.46 * ry);
    let glint = Rect::from_center_size(g, Vec2::new(rad * 0.42, rad * 0.16));
    let ga = 1.0 + 0.3 * h + 0.4 * t.glow;
    fill_vgrad(p, &rrect_points(glint, rad * 0.08), Color32::from_white_alpha(((if dark { 70.0 } else { 200.0 }) * ga).min(255.0) as u8), Color32::from_white_alpha(if dark { 10 } else { 60 }));
    inner_lines(p, &outer, c, if dark { 80.0 } else { 200.0 }, if dark { 80.0 } else { 34.0 });
    let (hi, lo) = if dark {
        (Color32::from_white_alpha(215), Color32::from_white_alpha(20))
    } else {
        (Color32::WHITE, Color32::from_white_alpha(110))
    };
    rim_lit(p, &outer, c, 1.1, hi, lo, l);
}

/// The thumb of a segmented switch: a drop of clear glass. Reads as liquid through a bright
/// bezel, a long glint along the top and a caustic glow pooling at the bottom. `press`
/// (0..1) lifts it toward the light: it turns clearer and more lens-like (thicker bright
/// edge, brighter caustic). `t` adds the pointer light.

pub fn drop_t(p: &Painter, r: Rect, dark: bool, press: f32, t: &Touch) {
    let rad = r.height().min(r.width()) * 0.5;
    shadow_rrect_l(p, r, rad, (if dark { 0.55 } else { 0.3 }) * (1.0 + press), 1.0 + 0.4 * press);
    let seg = 12;
    let outer = rrect_n(r, rad, seg);
    let band = (rad * (0.5 + 0.2 * press)).clamp(3.0, 12.0);
    let inner = rrect_n(r.shrink(band), (rad - band).max(0.5), seg);
    // held: the body clears up (more lens, less milk)
    let body = if dark { 16.0 - 6.0 * press } else { 90.0 - 35.0 * press };
    fill_vgrad(p, &outer, Color32::from_white_alpha(body as u8), Color32::from_white_alpha((body * 0.45) as u8));
    sheen(p, &outer, r.center(), r.width() * 0.5, dark, t);
    let l: Near = (t.hover > 0.0).then(|| (t.light, t.hover * 0.7, reach(r.height() * 1.5)));
    bezel(p, &outer, &inner, r.center(), (if dark { 78.0 } else { 175.0 }) * (1.0 + 0.7 * press), None, l);
    // caustic: light focused through the drop pools along its lower inside edge
    let pool = Rect::from_min_max(Pos2::new(r.left() + rad * 0.7, r.bottom() - r.height() * 0.38), Pos2::new(r.right() - rad * 0.7, r.bottom() - 2.0));
    if pool.width() > 2.0 {
        let a = (if dark { 26.0 } else { 90.0 }) * (1.0 + 1.2 * press);
        fill_vgrad(p, &rrect_points(pool, pool.height() * 0.5), Color32::TRANSPARENT, Color32::from_white_alpha(a.min(255.0) as u8));
    }
    // a long glint near the top, like a window reflected on a curved surface
    let g = Rect::from_min_max(Pos2::new(r.left() + rad * 0.55, r.top() + 2.2), Pos2::new(r.right() - rad * 0.9, r.top() + 2.2 + r.height() * 0.16));
    if g.width() > 2.0 {
        let a = (if dark { 90.0 } else { 230.0 }) * (1.0 + 0.5 * press);
        fill_vgrad(p, &rrect_points(g, g.height() * 0.5), Color32::from_white_alpha(a.min(255.0) as u8), Color32::from_white_alpha(if dark { 8 } else { 40 }));
    }
    inner_lines(p, &outer, r.center(), if dark { 80.0 } else { 200.0 }, if dark { 70.0 } else { 30.0 });
    let (hi, lo) = if dark { (Color32::from_white_alpha(230), Color32::from_white_alpha(30)) } else { (Color32::WHITE, Color32::from_white_alpha(120)) };
    rim_lit(p, &outer, r.center(), 1.1 + 0.5 * press, hi, lo, l);
}
