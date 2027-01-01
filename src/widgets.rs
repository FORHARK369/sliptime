//! Hand-drawn controls: wheel picker, segmented switch, chips, toggle, round buttons, ring, digits.

use crate::glass;
use crate::theme::{self, Pal};
use egui::{
    epaint::PathShape, Align2, Color32, CornerRadius, Event, FontId, Id, MouseWheelUnit, Pos2, Rect,
    Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

// ---------------------------------------------------------------- wheel picker

#[derive(Clone, Copy, Default)]
struct WheelState {
    pos: f32,
    vel: f32,
    target: Option<f32>,
    scroll: f32,
    ext: usize,
    init: bool,
    /// fast consecutive wheel notches accelerate
    last_tick: f64,
    streak: f32,
}

pub struct Wheel {
    pub id: Id,
    pub n: usize,
    /// shown value = index * step
    pub step: usize,
    pub rows: usize,
    pub item_h: f32,
    pub width: f32,
    pub font: f32,
    pub wrap: bool,
    pub unit: Option<&'static str>,
    /// shown value = base + index * step
    pub base: usize,
    pub fmt: Option<fn(usize) -> String>,
}

impl Wheel {
    pub fn new(id: impl std::hash::Hash + std::fmt::Debug, n: usize) -> Self {
        Self {
            id: Id::new(id),
            n,
            step: 1,
            rows: 5,
            item_h: 38.0,
            width: 76.0,
            font: 26.0,
            wrap: true,
            unit: None,
            base: 0,
            fmt: None,
        }
    }
    pub fn compact(mut self) -> Self {
        self.rows = 3;
        self.item_h = 32.0;
        self.font = 21.0;
        self.width = 66.0;
        self
    }
    pub fn step(mut self, s: usize) -> Self {
        self.step = s;
        self
    }
    pub fn unit(mut self, u: &'static str) -> Self {
        self.unit = Some(u);
        self
    }
    pub fn base(mut self, b: usize) -> Self {
        self.base = b;
        self
    }
    pub fn fmt(mut self, f: fn(usize) -> String) -> Self {
        self.fmt = Some(f);
        self
    }
    pub fn no_wrap(mut self) -> Self {
        self.wrap = false;
        self
    }

    fn norm(&self, p: f32) -> usize {
        let i = p.round() as i64;
        if self.wrap {
            i.rem_euclid(self.n as i64) as usize
        } else {
            i.clamp(0, self.n as i64 - 1) as usize
        }
    }

    /// Nearest position that displays index `v`.
    fn nearest(&self, from: f32, v: usize) -> f32 {
        if !self.wrap {
            return v as f32;
        }
        let n = self.n as f32;
        let base = (from / n).floor() * n + v as f32;
        [base - n, base, base + n]
            .into_iter()
            .min_by(|a, b| (a - from).abs().total_cmp(&(b - from).abs()))
            .unwrap()
    }

    /// `value` is an index (0..n). Returns the response; `value` updates live.
    pub fn show(self, ui: &mut Ui, pal: &Pal, value: &mut usize) -> Response {
        let h = self.item_h * self.rows as f32;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(self.width, h), Sense::click_and_drag());
        let mut st: WheelState = ui.data(|d| d.get_temp(self.id)).unwrap_or_default();
        if !st.init {
            st = WheelState { pos: *value as f32, ext: *value, init: true, ..Default::default() };
        }
        // externally changed value (preset chip etc.) -> animate there
        if *value != st.ext {
            st.target = Some(self.nearest(st.pos, *value));
            st.vel = 0.0;
        }

        let dt = ui.input(|i| i.stable_dt).clamp(0.001, 0.05);
        let radius = self.item_h * (self.rows as f32 * 0.5 + 0.2);
        let ang = self.item_h / radius;

        if resp.dragged() {
            let dy = resp.drag_delta().y;
            let d = -dy / self.item_h;
            st.pos += d;
            let inst = d / dt;
            st.vel = st.vel * 0.55 + inst * 0.45;
            st.target = None;
        } else if resp.drag_stopped() {
            st.vel = st.vel.clamp(-45.0, 45.0);
        }

        if resp.hovered() {
            let mut steps = 0.0f32;
            ui.input(|i| {
                if i.key_pressed(egui::Key::ArrowDown) {
                    steps += 1.0;
                }
                if i.key_pressed(egui::Key::ArrowUp) {
                    steps -= 1.0;
                }
                for e in &i.events {
                    if let Event::MouseWheel { unit, delta, .. } = e {
                        match unit {
                            MouseWheelUnit::Line => steps += -delta.y.signum() * delta.y.abs().max(1.0).round(),
                            MouseWheelUnit::Point => st.scroll += -delta.y,
                            MouseWheelUnit::Page => steps += -delta.y.signum() * 3.0,
                        }
                    }
                }
            });
            let pts = (st.scroll / 36.0).trunc();
            st.scroll -= pts * 36.0;
            steps += pts;
            if steps != 0.0 {
                // spin the mouse wheel fast and it takes bigger strides
                let now = ui.input(|i| i.time);
                st.streak = if now - st.last_tick < 0.09 { (st.streak + 1.0).min(12.0) } else { 0.0 };
                st.last_tick = now;
                steps *= 1.0 + (st.streak / 3.0).floor();
                let base = st.target.unwrap_or(st.pos).round();
                st.target = Some(base + steps);
                st.vel = 0.0;
            }
        }

        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let dy = ((p.y - rect.center().y) / radius).clamp(-0.98, 0.98);
                let d = (dy.asin() / ang).round();
                if d != 0.0 {
                    st.target = Some(st.pos.round() + d);
                    st.vel = 0.0;
                }
            }
        }

        let mut animating = false;
        if !resp.dragged() {
            if let Some(t) = st.target {
                let k = 1.0 - (-dt * 16.0).exp();
                st.pos += (t - st.pos) * k;
                if (t - st.pos).abs() < 0.002 {
                    st.pos = t;
                    st.target = None;
                } else {
                    animating = true;
                }
            } else if st.vel.abs() > 0.01 {
                st.pos += st.vel * dt;
                st.vel *= (-dt * 3.6).exp();
                if st.vel.abs() < 2.2 {
                    // aim for the slot it would naturally coast into
                    st.target = Some((st.pos + st.vel * 0.12).round());
                    st.vel = 0.0;
                }
                animating = true;
            } else if (st.pos - st.pos.round()).abs() > 0.001 {
                st.target = Some(st.pos.round());
                animating = true;
            }
        }
        if !self.wrap {
            let max = (self.n - 1) as f32;
            if st.pos < 0.0 || st.pos > max {
                if !resp.dragged() {
                    st.target = Some(st.pos.clamp(0.0, max));
                    st.vel = 0.0;
                } else {
                    // rubber band
                    let over = if st.pos < 0.0 { st.pos } else { st.pos - max };
                    st.pos -= over * 0.5;
                }
            }
            if let Some(t) = st.target {
                st.target = Some(t.clamp(0.0, max));
            }
        }
        if animating || resp.dragged() {
            ui.ctx().request_repaint();
        }

        let new = self.norm(st.pos);
        *value = new;
        st.ext = new;
        ui.data_mut(|d| d.insert_temp(self.id, st));

        // ---- paint
        let painter = ui.painter_at(rect.expand(2.0));
        let c = rect.center();
        let band = Rect::from_center_size(c, Vec2::new(self.width - 4.0, self.item_h - 2.0));
        let _ = band;
        let half = self.rows as i32 / 2 + 1;
        let base = st.pos.floor() as i64;
        for k in -half..=half + 1 {
            let idx = base + k as i64;
            let d = idx as f32 - st.pos;
            let a = d * ang;
            if a.abs() >= FRAC_PI_2 * 0.98 {
                continue;
            }
            if !self.wrap && (idx < 0 || idx >= self.n as i64) {
                continue;
            }
            let ix = idx.rem_euclid(self.n as i64) as usize;
            let shown = self.base + ix * self.step;
            let s = a.cos();
            let y = c.y + radius * a.sin();
            let near = (1.0 - d.abs()).clamp(0.0, 1.0);
            let size = theme::quant(self.font * (0.62 + 0.38 * s.powf(1.5)), ui.ctx().pixels_per_point(), 1.0);
            let col = lerp_color(pal.text3, pal.text, near * near);
            // fade out well before the cylinder edge so rows never crowd the rim
            let edge = ((s - 0.42) / 0.38).clamp(0.0, 1.0);
            let alpha = edge * edge * (3.0 - 2.0 * edge);
            if alpha <= 0.01 {
                continue;
            }
            let col = col.gamma_multiply(alpha);
            let font = if near > 0.5 { theme::medium(size) } else { theme::regular(size) };
            let label = match self.fmt {
                Some(f) => f(ix),
                None => format!("{:02}", shown),
            };
            painter.text(Pos2::new(c.x, y), Align2::CENTER_CENTER, label, font, col);
        }
        if let Some(u) = self.unit {
            painter.text(
                Pos2::new(rect.right() - 2.0, c.y + self.font * 0.18),
                Align2::RIGHT_CENTER,
                u,
                theme::regular(11.5),
                pal.text3,
            );
        }
        resp
    }
}

/// Draws the selection band behind a group of wheels. Call before the wheels.
pub fn wheel_band(ui: &Ui, pal: &Pal, center_y: f32, x0: f32, x1: f32, item_h: f32) {
    let r = Rect::from_min_max(Pos2::new(x0, center_y - item_h * 0.5), Pos2::new(x1, center_y + item_h * 0.5));
    if pal.glass {
        glass::panel(ui.painter(), r, 12.0, pal.dark, 0.5);
        return;
    }
    ui.painter().rect_filled(r, CornerRadius::same(10), pal.card);
    ui.painter().rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0, pal.card_stroke), StrokeKind::Inside);
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()), f(a.a(), b.a()))
}

// ---------------------------------------------------------------- segmented

/// Thumb of a segmented switch: a spring-driven position the pointer can also drag.
#[derive(Clone, Copy, Default)]
struct Drop {
    pos: f32,
    vel: f32,
    press: f32,
    drag: bool,
    init: bool,
    /// jelly wobble after landing: squash amount and its rate
    wob: f32,
    wob_v: f32,
}

/// A segmented switch whose thumb is a drop of liquid: click a segment and it springs over,
/// stretching with speed and squishing as it lands; or grab it and drag it across.
/// Only animates while something is moving.
pub fn segmented(ui: &mut Ui, pal: &Pal, id: &str, opts: &[&str], sel: &mut usize, width: f32, height: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let n = opts.len().max(1);
    let nf = n as f32;
    let seg = width / nf;
    let key = Id::new(id).with("drop");
    let mut st: Drop = ui.data(|d| d.get_temp(key)).unwrap_or_default();
    if !st.init {
        st = Drop { pos: *sel as f32, init: true, ..Default::default() };
    }
    let dt = ui.input(|i| i.stable_dt).clamp(0.001, 0.033);
    let mut changed = false;
    let prev_vel = st.vel;
    let slot = |x: f32| (x - rect.left()) / seg - 0.5;

    if resp.drag_started_by(egui::PointerButton::Primary) {
        st.drag = true;
    }
    if st.drag {
        if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
            // follow the finger with a little lag, and let it pull slightly past the ends
            let target = slot(p.x).clamp(-0.18, nf - 1.0 + 0.18);
            let k = 1.0 - (-dt * 28.0).exp();
            let next = st.pos + (target - st.pos) * k;
            st.vel = st.vel * 0.5 + 0.5 * (next - st.pos) / dt;
            st.pos = next;
        }
        if !resp.dragged() || ui.input(|i| !i.pointer.primary_down()) {
            st.drag = false;
            let i = st.pos.round().clamp(0.0, nf - 1.0) as usize;
            if i != *sel {
                *sel = i;
                changed = true;
            }
        }
    } else {
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let i = ((p.x - rect.left()) / seg).floor().clamp(0.0, nf - 1.0) as usize;
                if i != *sel {
                    *sel = i;
                    changed = true;
                }
            }
        }
        // under-damped spring: a small overshoot reads as liquid settling
        let target = *sel as f32;
        let (k, c) = (240.0, 21.0);
        let a = k * (target - st.pos) - c * st.vel;
        st.vel += a * dt;
        st.pos += st.vel * dt;
        if (target - st.pos).abs() < 0.002 && st.vel.abs() < 0.02 {
            st.pos = target;
            st.vel = 0.0;
        }
    }
    // landing: deceleration kicks a lightly damped oscillator, so the drop wobbles as it stops
    let decel = ((prev_vel.abs() - st.vel.abs()) / dt).max(0.0);
    let (kw_, cw_) = (520.0, 11.0);
    let mut left = dt;
    while left > 0.0 {
        let h = left.min(1.0 / 240.0);
        let a = -kw_ * st.wob - cw_ * st.wob_v + decel * 2.4;
        st.wob_v += a * h;
        st.wob += st.wob_v * h;
        left -= h;
    }
    if st.wob.abs() < 0.003 && st.wob_v.abs() < 0.03 && decel == 0.0 {
        st.wob = 0.0;
        st.wob_v = 0.0;
    }
    let pressing = st.drag || resp.is_pointer_button_down_on();
    st.press += ((pressing as u8 as f32) - st.press) * (1.0 - (-dt * 18.0).exp());
    if (st.press - pressing as u8 as f32).abs() < 0.01 {
        st.press = pressing as u8 as f32;
    }
    let moving = st.drag || st.vel.abs() > 0.0 || (st.press > 0.0 && st.press < 1.0) || st.wob != 0.0;
    let touch = if pal.glass { glass::touch(ui, key, resp.hovered() || st.drag, false) } else { glass::Touch::default() };
    if moving {
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| d.insert_temp(key, st));

    // ---- paint
    let p = ui.painter();
    let speed = (st.vel.abs() * seg / 900.0).min(1.0);
    let stretch = if pal.glass { 0.42 } else { 0.18 } * speed;
    let wob = st.wob.clamp(-1.5, 1.5) * if pal.glass { 0.09 } else { 0.04 };
    let swell = if pal.glass { 1.0 } else { 0.5 };
    let kw = ((seg - 6.0) * (1.0 + stretch) + 7.0 * st.press * swell) * (1.0 + wob);
    let kh = ((height - 6.0) * (1.0 - 0.3 * stretch) + 6.0 * st.press * swell) * (1.0 - wob);
    let cx = rect.left() + seg * (st.pos + 0.5);
    let knob = Rect::from_center_size(Pos2::new(cx, rect.center().y), Vec2::new(kw, kh));
    if pal.glass {
        // recessed channel with a drop of glass floating in it
        let pts = glass::rrect_points(rect, height * 0.5);
        let (t, b) = if pal.dark { (Color32::from_black_alpha(46), Color32::from_white_alpha(6)) } else { (Color32::from_black_alpha(16), Color32::from_white_alpha(60)) };
        glass::fill_vgrad(p, &pts, t, b);
        let (hi, lo) = if pal.dark { (Color32::from_white_alpha(18), Color32::from_white_alpha(18)) } else { (Color32::from_black_alpha(14), Color32::from_black_alpha(14)) };
        glass::rim(p, &pts, rect.center(), 1.0, hi, lo);
        glass::drop_t(p, knob, pal.dark, st.press, &touch);
    } else {
        let r = CornerRadius::same((height * 0.5) as u8);
        p.rect_filled(rect, r, pal.track);
        let kr = CornerRadius::same((kh.min(height) * 0.5) as u8);
        let knob_fill = if pal.dark { Color32::from_white_alpha(30) } else { Color32::WHITE };
        p.rect_filled(knob, kr, knob_fill);
        if !pal.dark {
            p.rect_stroke(knob, kr, Stroke::new(1.0, pal.card_stroke), StrokeKind::Outside);
        }
    }
    for (i, o) in opts.iter().enumerate() {
        let cell = Rect::from_min_size(Pos2::new(rect.left() + seg * i as f32, rect.top()), Vec2::new(seg, height));
        let on = (1.0 - (st.pos - i as f32).abs()).clamp(0.0, 1.0);
        let col = lerp_color(pal.text2, pal.text, on);
        let font = if on > 0.5 { theme::medium(13.5) } else { theme::regular(13.5) };
        ui.painter().text(cell.center(), Align2::CENTER_CENTER, *o, font, col);
    }
    if st.drag {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    changed
}

// ---------------------------------------------------------------- chip

pub fn chip_width(ui: &Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.to_string(), theme::regular(12.5), Color32::WHITE).size().x + 22.0
}

pub fn chip(ui: &mut Ui, pal: &Pal, label: &str, selected: bool) -> Response {
    let font = theme::regular(12.5);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font.clone(), pal.text);
    let size = Vec2::new(galley.size().x + 22.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let t = ui.ctx().animate_bool_with_time(resp.id, selected, 0.15);
    let touch = glass::touch(ui, resp.id, resp.hovered(), resp.is_pointer_button_down_on());
    let h = touch.hover;
    let fill = lerp_color(lerp_color(pal.card, pal.hover, h), pal.accent_alpha(48), t);
    let stroke = lerp_color(pal.card_stroke, pal.accent_alpha(140), t);
    let p = ui.painter();
    let (sx, sy) = touch.squish();
    if pal.glass {
        let a = if pal.dark { 10.0 + 10.0 * h + 22.0 * t } else { 64.0 + 40.0 * h + 100.0 * t };
        let top = Color32::from_white_alpha(a as u8);
        let bot = Color32::from_white_alpha((a * 0.35) as u8);
        let tint = (t > 0.01).then(|| pal.accent.gamma_multiply(t));
        glass::pill(p, rect, 14.0, pal.dark, (lerp_color(top, pal.accent_alpha(70), t * 0.6), bot), tint, &touch);
    } else {
        let rr = Rect::from_center_size(rect.center(), Vec2::new(rect.width() * sx, rect.height() * sy));
        let r = CornerRadius::same((rr.height() * 0.5) as u8);
        p.rect_filled(rr, r, fill);
        p.rect_stroke(rr, r, Stroke::new(1.0, stroke), StrokeKind::Inside);
    }
    p.text(rect.center(), Align2::CENTER_CENTER, label, font, lerp_color(pal.text2, pal.text, t.max(h)));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

// ---------------------------------------------------------------- toggle

pub fn toggle(ui: &mut Ui, pal: &Pal, on: &mut bool) -> Response {
    let size = Vec2::new(42.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.18);
    let p = ui.painter();
    let r = CornerRadius::same(11);
    if pal.glass {
        let pts = glass::rrect_points(rect, 11.0);
        let off_t = if pal.dark { Color32::from_black_alpha(50) } else { Color32::from_black_alpha(18) };
        let on_t = pal.accent_alpha(if pal.dark { 150 } else { 170 });
        glass::fill_vgrad(p, &pts, lerp_color(off_t, on_t, t), lerp_color(Color32::from_white_alpha(8), pal.accent_alpha(90), t));
        let (hi, lo) = if pal.dark { (Color32::from_white_alpha(20), Color32::from_white_alpha(20)) } else { (Color32::from_black_alpha(14), Color32::from_black_alpha(14)) };
        glass::rim(p, &pts, rect.center(), 1.0, hi, lo);
        let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
        let touch = glass::touch(ui, resp.id, resp.hovered(), resp.is_pointer_button_down_on());
        let mut tk = touch;
        tk.hover = 0.6 + 0.4 * touch.hover;
        if touch.hover == 0.0 {
            tk.light = Pos2::new(x - 4.0, rect.center().y - 5.0);
        }
        glass::orb_t(ui.painter(), Pos2::new(x, rect.center().y), 8.5 + 0.8 * touch.hover, pal.dark, None, &tk);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        return resp;
    }
    let off_fill = Color32::TRANSPARENT;
    p.rect_filled(rect, r, lerp_color(off_fill, pal.accent, t));
    p.rect_stroke(rect, r, Stroke::new(1.0, lerp_color(pal.text2, pal.accent, t)), StrokeKind::Inside);
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
    let knob_r = 5.0 + 2.0 * t + if resp.hovered() { 1.0 } else { 0.0 };
    p.circle_filled(Pos2::new(x, rect.center().y), knob_r, lerp_color(pal.text2, pal.on_accent, t));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

// ---------------------------------------------------------------- round buttons

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Play,
    Pause,
    Reset,
    /// run the same timer again
    #[cfg_attr(not(windows), allow(dead_code))]
    Repeat,
    /// focus cycle: a bullseye
    Focus,
    /// countdown: an hourglass
    Hourglass,
    /// quick break: a cup
    Cup,
    /// settings
    Gear,
}

fn arc(c: Pos2, r: f32, a0: f32, a1: f32) -> Vec<Pos2> {
    let n = 24;
    (0..=n).map(|i| {
        let a = a0 + (a1 - a0) * i as f32 / n as f32;
        Pos2::new(c.x + r * a.cos(), c.y + r * a.sin())
    }).collect()
}

/// Icon glyphs, scaled by `s` (about a sixth of the button diameter).
pub fn draw_icon(p: &egui::Painter, c: Pos2, s: f32, icon: Icon, fg: Color32) {
    let w = (s * 0.42).clamp(1.2, 1.9);
    match icon {
        Icon::Play => {
            let pts = vec![Pos2::new(c.x - s * 0.75, c.y - s), Pos2::new(c.x + s * 1.05, c.y), Pos2::new(c.x - s * 0.75, c.y + s)];
            p.add(Shape::convex_polygon(pts, fg, Stroke::NONE));
        }
        Icon::Pause => {
            let bw = s * 0.42;
            for dx in [-s * 0.5, s * 0.5] {
                let r = Rect::from_center_size(Pos2::new(c.x + dx, c.y), Vec2::new(bw, s * 2.0));
                p.rect_filled(r, CornerRadius::same(2), fg);
            }
        }
        Icon::Reset => {
            let pts = arc(c, s * 0.95, -PI * 0.15, -PI * 0.15 + TAU * 0.8);
            let end = pts[0];
            p.add(Shape::line(pts, Stroke::new(1.8, fg)));
            // arrow head at the start of the arc, pointing "backwards"
            let tip = end + Vec2::new(0.0, -s * 0.55);
            let head = vec![tip, end + Vec2::new(s * 0.55, s * 0.05), end + Vec2::new(-s * 0.35, s * 0.25)];
            p.add(Shape::convex_polygon(head, fg, Stroke::NONE));
        }
        Icon::Repeat => {
            // clockwise loop with the head at the top
            let r = s * 1.0;
            let a1 = -FRAC_PI_2 - 0.35;
            let pts = arc(c, r, a1 - TAU * 0.78, a1);
            let end = *pts.last().unwrap();
            p.add(Shape::line(pts, Stroke::new(w, fg)));
            let h = s * 0.62;
            let head = vec![end + Vec2::new(h * 0.95, 0.0), end + Vec2::new(-h * 0.2, -h * 0.75), end + Vec2::new(-h * 0.2, h * 0.75)];
            p.add(Shape::convex_polygon(head, fg, Stroke::NONE));
        }
        Icon::Focus => {
            p.circle_stroke(c, s * 1.08, Stroke::new(w, fg));
            p.circle_filled(c, s * 0.42, fg);
        }
        Icon::Gear => {
            // a cog: solid ring with eight square teeth and a hole
            let (ro, rb) = (s * 1.5, s * 1.05);
            for k in 0..8 {
                let a = k as f32 * TAU / 8.0 + TAU / 16.0;
                let d = Vec2::new(a.cos(), a.sin());
                p.line_segment([c + d * (rb - 0.5), c + d * ro], Stroke::new(s * 0.62, fg));
            }
            p.circle_stroke(c, rb * 0.78, Stroke::new(rb * 0.5, fg));
        }
        Icon::Cup => {
            // mug body, handle on the right, two steam strokes above
            let st = Stroke::new(w, fg);
            let (bw, top, bot) = (s * 0.78, c.y - s * 0.25, c.y + s * 1.05);
            let dx = -s * 0.22;
            let body = vec![
                Pos2::new(c.x + dx - bw, top),
                Pos2::new(c.x + dx + bw, top),
                Pos2::new(c.x + dx + bw * 0.86, bot),
                Pos2::new(c.x + dx - bw * 0.86, bot),
            ];
            p.add(Shape::convex_polygon(body, fg, Stroke::NONE));
            let hc = Pos2::new(c.x + dx + bw + s * 0.02, c.y + s * 0.38);
            p.add(Shape::line(arc(hc, s * 0.42, -PI * 0.5, PI * 0.5), st));
            for k in [-0.38f32, 0.38] {
                let x = c.x + dx + bw * k;
                p.line_segment([Pos2::new(x, top - s * 0.32), Pos2::new(x, top - s * 1.0)], Stroke::new(w * 0.85, fg));
            }
        }
        Icon::Hourglass => {
            let (hw, hh) = (s * 0.8, s * 1.1);
            let st = Stroke::new(w, fg);
            p.line_segment([Pos2::new(c.x - hw - s * 0.2, c.y - hh), Pos2::new(c.x + hw + s * 0.2, c.y - hh)], st);
            p.line_segment([Pos2::new(c.x - hw - s * 0.2, c.y + hh), Pos2::new(c.x + hw + s * 0.2, c.y + hh)], st);
            let glass = vec![
                Pos2::new(c.x - hw, c.y - hh),
                Pos2::new(c.x + hw, c.y - hh),
                Pos2::new(c.x - hw, c.y + hh),
                Pos2::new(c.x + hw, c.y + hh),
            ];
            p.add(Shape::closed_line(glass, st));
            // sand settled in the bottom bulb
            p.add(Shape::convex_polygon(
                vec![Pos2::new(c.x, c.y + hh * 0.35), Pos2::new(c.x + hw * 0.62, c.y + hh * 0.9), Pos2::new(c.x - hw * 0.62, c.y + hh * 0.9)],
                fg,
                Stroke::NONE,
            ));
        }
    }
}

pub fn round_button(ui: &mut Ui, pal: &Pal, id: &str, icon: Icon, diameter: f32, primary: bool, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(diameter), if enabled { Sense::click() } else { Sense::hover() });
    let touch = glass::touch(ui, Id::new((id, "t")), enabled && resp.hovered(), enabled && resp.is_pointer_button_down_on());
    let h = touch.hover;
    let c = rect.center();
    let sc = touch.scale();
    let r = diameter * 0.5 * sc;
    let p = ui.painter();
    let fg;
    if pal.glass {
        let tint = if primary && enabled { Some(pal.accent) } else { None };
        glass::orb_t(p, c, diameter * 0.5, pal.dark, tint, &touch);
        fg = if enabled { pal.text } else { pal.text3 };
    } else if primary {
        let base = if enabled { pal.accent } else { pal.track };
        let fill = lerp_color(base, Color32::WHITE, 0.10 * h);
        p.circle_filled(c, r, fill);
        fg = if enabled { pal.on_accent } else { pal.text3 };
    } else {
        p.circle_filled(c, r, lerp_color(pal.card, pal.hover, h));
        p.circle_stroke(c, r - 0.5, Stroke::new(1.0, pal.card_stroke));
        fg = if enabled { pal.text } else { pal.text3 };
    }
    draw_icon(p, c, diameter * 0.17 * sc, icon, fg);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

// ---------------------------------------------------------------- ring

pub fn ring(ui: &Ui, pal: &Pal, center: Pos2, radius: f32, frac: f32, width: f32, glow: f32) {
    let p = ui.painter();
    p.circle_stroke(center, radius, Stroke::new(width, pal.track));
    let frac = frac.clamp(0.0, 1.0);
    if frac <= 0.0005 {
        return;
    }
    let n = ((160.0 * frac) as usize).max(2);
    let start = -FRAC_PI_2 + TAU * (1.0 - frac);
    let pts: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = start + TAU * frac * i as f32 / n as f32;
            Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    if pal.glass {
        // liquid light: tinted tail melting into a white-hot leading edge, with a soft halo
        let w0 = Color32::from_white_alpha(if pal.dark { 240 } else { 255 });
        let nn = pts.len();
        let mut m = egui::epaint::Mesh::default();
        let halo = width * 0.5 + 5.0 + 6.0 * glow;
        for (i, a) in pts.iter().enumerate() {
            let k = i as f32 / (nn - 1) as f32;
            let col = lerp_color(pal.accent, w0, k.powf(1.8));
            let haze = col.gamma_multiply(0.0);
            let dir = (*a - center).normalized();
            m.colored_vertex(*a + dir * halo, haze);
            m.colored_vertex(*a + dir * (width * 0.5), col);
            m.colored_vertex(*a - dir * (width * 0.5), col);
            m.colored_vertex(*a - dir * halo, haze);
            if i > 0 {
                let b = 4 * (i as u32 - 1);
                let c4 = 4 * i as u32;
                for (u, v) in [(0u32, 1u32), (1, 2), (2, 3)] {
                    m.add_triangle(b + u, b + v, c4 + u);
                    m.add_triangle(b + v, c4 + v, c4 + u);
                }
            }
        }
        p.add(Shape::mesh(m));
        let tip = *pts.last().unwrap();
        p.circle_filled(pts[0], width * 0.5, pal.accent);
        p.circle_filled(tip, width * 0.5 + 4.0 + 4.0 * glow, Color32::from_white_alpha(if pal.dark { 26 } else { 70 }));
        p.circle_filled(tip, width * 0.5, w0);
        return;
    }
    let col = pal.accent;
    if glow > 0.0 {
        p.add(PathShape::line(pts.clone(), Stroke::new(width + 8.0 * glow, pal.accent_alpha((60.0 * glow) as u8))));
    }
    let a = pts[0];
    let b = *pts.last().unwrap();
    p.add(PathShape::line(pts, Stroke::new(width, col)));
    p.circle_filled(a, width * 0.5, col);
    p.circle_filled(b, width * 0.5, col);
}

// ---------------------------------------------------------------- digits

pub fn digits_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    let p = ui.painter();
    let cell = p.layout_no_wrap("0".into(), font.clone(), Color32::WHITE).size().x;
    let colon = p.layout_no_wrap(":".into(), font, Color32::WHITE).size().x * 1.25;
    text.chars().map(|ch| if ch == ':' { colon } else { cell }).sum::<f32>().max(1.0)
}

/// Per-character pieces of a tabular time string: (char, font, centre), as `digits` draws them.
pub fn digit_parts(ui: &Ui, center: Pos2, text: &str, font: FontId) -> Vec<(String, FontId, Pos2)> {
    let p = ui.painter();
    let cell = p.layout_no_wrap("0".into(), font.clone(), Color32::WHITE).size();
    let colon = p.layout_no_wrap(":".into(), font.clone(), Color32::WHITE).size().x * 1.25;
    let total: f32 = text.chars().map(|ch| if ch == ':' { colon } else { cell.x }).sum();
    let mut x = center.x - total * 0.5;
    let mut out = Vec::with_capacity(text.len());
    for ch in text.chars() {
        let w = if ch == ':' { colon } else { cell.x };
        let dy = if ch == ':' { -cell.y * 0.06 } else { 0.0 };
        out.push((ch.to_string(), font.clone(), Pos2::new(x + w * 0.5, center.y + dy)));
        x += w;
    }
    out
}

/// Draws a time string with tabular (fixed-cell) digits so it never jitters while counting.
pub fn digits(ui: &Ui, center: Pos2, text: &str, font: FontId, color: Color32) {
    let p = ui.painter();
    for (ch, f, at) in digit_parts(ui, center, text, font) {
        p.text(at, Align2::CENTER_CENTER, ch, f, color);
    }
}

/// A soft card with rounded corners.
pub fn card(ui: &Ui, pal: &Pal, key: &str, rect: Rect) {
    if pal.glass {
        // a fixed key per card: resizing must not mint new state entries
        let id = Id::new(("card", key));
        let over = ui.rect_contains_pointer(rect);
        let mut t = glass::touch(ui, id, over, over && ui.input(|i| i.pointer.primary_down()));
        t.glow *= 0.5;
        t.press = 0.0;
        glass::panel_t(ui.painter(), rect, 22.0, pal.dark, 1.0, &t);
        return;
    }
    let r = CornerRadius::same(14);
    ui.painter().rect_filled(rect, r, pal.card);
    ui.painter().rect_stroke(rect, r, Stroke::new(1.0, pal.card_stroke), StrokeKind::Inside);
}
