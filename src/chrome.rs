//! Window chrome drawn by us: title bar, resize grips, and the compact "mini clock" view.

use crate::glass;
use crate::i18n::{self, en, t};
use crate::theme::{self, Pal};
use crate::timer::{fmt_dur, fmt_hm, next_at, Countdown};
use crate::ui::View;
use crate::widgets::{self, lerp_color};
use chrono::{Local, Timelike};
use egui::viewport::{ResizeDirection, WindowLevel};
use egui::{Align2, Color32, CornerRadius, CursorIcon, Id, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2, ViewportCommand};
use std::time::{Duration, Instant};

pub const TITLE_H: f32 = 40.0;
pub const FULL_SIZE: Vec2 = Vec2::new(380.0, 640.0);
pub const MINI_SIZE: Vec2 = Vec2::new(168.0, 68.0);
/// click-through: width of the edge band that still catches the mouse (logical px)
pub const BAND: f32 = 9.0;
pub const MINI_MIN_OPACITY: f32 = 0.05;
pub const BIG_MIN_OPACITY: f32 = 0.4;

#[derive(Clone, Copy, PartialEq)]
pub enum Glyph {
    Pin,
    Shrink,
    Expand,
    Minimize,
    Close,
}

fn glyph(p: &egui::Painter, c: Pos2, g: Glyph, col: Color32, on: bool, accent: Color32) {
    let s = Stroke::new(1.3, col);
    match g {
        Glyph::Pin => {
            // an upright pushpin: cap, tapered body, collar, needle
            let col_on = if on { accent } else { col };
            let st = Stroke::new(1.2, col_on);
            let top = c.y - 6.5;
            let collar = c.y + 1.5;
            let body = vec![
                Pos2::new(c.x - 2.6, top),
                Pos2::new(c.x + 2.6, top),
                Pos2::new(c.x + 3.4, collar),
                Pos2::new(c.x - 3.4, collar),
            ];
            if on {
                p.add(Shape::convex_polygon(body, col_on, Stroke::NONE));
            } else {
                p.add(Shape::closed_line(body, st));
            }
            p.line_segment([Pos2::new(c.x - 4.0, top), Pos2::new(c.x + 4.0, top)], st);
            p.line_segment([Pos2::new(c.x - 5.2, collar), Pos2::new(c.x + 5.2, collar)], st);
            p.line_segment([Pos2::new(c.x, collar), Pos2::new(c.x, c.y + 7.0)], st);
        }
        Glyph::Shrink => {
            // two corners pointing inwards
            for (sx, sy) in [(-1.0, -1.0), (1.0, 1.0)] {
                let corner = c + Vec2::new(sx * 1.5, sy * 1.5);
                p.line_segment([corner, corner + Vec2::new(sx * 4.0, 0.0)], s);
                p.line_segment([corner, corner + Vec2::new(0.0, sy * 4.0)], s);
            }
            let _ = Pos2::ZERO;
        }
        Glyph::Expand => {
            for (sx, sy) in [(-1.0, -1.0), (1.0, 1.0)] {
                let corner = c + Vec2::new(sx * 5.5, sy * 5.5);
                p.line_segment([corner, corner - Vec2::new(sx * 4.0, 0.0)], s);
                p.line_segment([corner, corner - Vec2::new(0.0, sy * 4.0)], s);
            }
        }
        Glyph::Minimize => {
            p.line_segment([c + Vec2::new(-5.0, 0.0), c + Vec2::new(5.0, 0.0)], s);
        }
        Glyph::Close => {
            p.line_segment([c + Vec2::new(-4.5, -4.5), c + Vec2::new(4.5, 4.5)], s);
            p.line_segment([c + Vec2::new(4.5, -4.5), c + Vec2::new(-4.5, 4.5)], s);
        }
    }
}

/// A flat caption button. Returns true when clicked.
fn cap_button(ui: &mut Ui, pal: &Pal, rect: Rect, g: Glyph, on: bool, alpha: f32) -> bool {
    let resp = ui.interact(rect, Id::new(("cap", g as u8, rect.left() as i32)), Sense::click());
    let h = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
    let p = ui.painter();
    if h > 0.0 {
        let bg = if g == Glyph::Close && !pal.glass {
            Color32::from_rgb(196, 43, 28).gamma_multiply(h)
        } else if pal.dark {
            Color32::from_white_alpha((18.0 * h) as u8)
        } else {
            Color32::from_black_alpha((12.0 * h) as u8)
        };
        let r = rect.shrink2(Vec2::new(3.0, 6.0));
        if pal.glass {
            let pts = glass::rrect_points(r, 7.0);
            glass::fill_vgrad(p, &pts, bg, bg.gamma_multiply(0.4));
            glass::rim(p, &pts, r.center(), 1.0, Color32::from_white_alpha((60.0 * h) as u8), Color32::TRANSPARENT);
        } else {
            p.rect_filled(r, CornerRadius::same(5), bg);
        }
    }
    let base = if g == Glyph::Close && h > 0.5 && !pal.glass { Color32::WHITE } else { lerp_color(pal.text2, pal.text, h) };
    glyph(p, rect.center(), g, base.gamma_multiply(alpha), on, pal.accent);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Default);
    }
    resp.clicked()
}

fn logo(p: &egui::Painter, c: Pos2, r: f32, col: Color32, accent: Color32) {
    // a tiny dial: ring, one hand, accent tip
    p.circle_stroke(c, r, Stroke::new(1.4, col));
    p.line_segment([c, c + Vec2::new(0.0, -r * 0.62)], Stroke::new(1.4, col));
    p.line_segment([c, c + Vec2::new(r * 0.45, r * 0.2)], Stroke::new(1.4, accent));
}

impl View {
    pub fn toggle_mini(&mut self, ctx: &egui::Context, compact: bool) {
        let size = if compact { self.full_size } else { MINI_SIZE };
        self.expanding = compact;
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
    }

    pub fn set_pinned(&mut self, ctx: &egui::Context, on: bool) {
        self.pinned = on;
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if on { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal }));
    }

    pub fn title_bar(&mut self, ui: &mut Ui, tb: Rect) {
        let pal = self.pal;
        let ctx = ui.ctx().clone();
        let drag = ui.interact(tb, Id::new("titlebar"), Sense::click_and_drag());
        if drag.drag_started_by(egui::PointerButton::Primary) && ui.input(|i| i.pointer.primary_down()) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            self.toggle_mini(&ctx, false);
        }
        let p = ui.painter();
        logo(p, Pos2::new(tb.left() + 20.0, tb.center().y), 6.5, pal.text2, pal.accent);
        p.text(Pos2::new(tb.left() + 34.0, tb.center().y), Align2::LEFT_CENTER, "SlipTime", theme::regular(12.5), pal.text2);

        let w = 44.0;
        let mut x = tb.right();
        let next = |x: &mut f32| {
            *x -= w;
            Rect::from_min_size(Pos2::new(*x, tb.top()), Vec2::new(w, TITLE_H))
        };
        let close = next(&mut x);
        let minimize = next(&mut x);
        let shrink = next(&mut x);
        let pin = next(&mut x);
        if cap_button(ui, &pal, close, Glyph::Close, false, 1.0) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if cap_button(ui, &pal, minimize, Glyph::Minimize, false, 1.0) {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
        if cap_button(ui, &pal, shrink, Glyph::Shrink, false, 1.0) {
            self.toggle_mini(&ctx, false);
        }
        if cap_button(ui, &pal, pin, Glyph::Pin, self.pinned, 1.0) {
            let on = !self.pinned;
            self.set_pinned(&ctx, on);
        }
    }

    /// Edge grips so the borderless window can still be resized. Left button only: the system
    /// resize loop runs until the button that started it is released, so a right-press must never start it.
    pub fn grips(&mut self, ui: &mut Ui, r: Rect) {
        let g = if self.passthrough { BAND } else { 5.0 };
        let c = if self.passthrough { BAND + 6.0 } else { 12.0 };
        let zones = [
            (Rect::from_min_max(r.left_top(), Pos2::new(r.left() + c, r.top() + g)), ResizeDirection::NorthWest, CursorIcon::ResizeNwSe),
            (Rect::from_min_max(Pos2::new(r.right() - c, r.top()), Pos2::new(r.right(), r.top() + g)), ResizeDirection::NorthEast, CursorIcon::ResizeNeSw),
            (Rect::from_min_max(Pos2::new(r.left(), r.bottom() - c), Pos2::new(r.left() + c, r.bottom())), ResizeDirection::SouthWest, CursorIcon::ResizeNeSw),
            (Rect::from_min_max(Pos2::new(r.right() - c, r.bottom() - c), r.right_bottom()), ResizeDirection::SouthEast, CursorIcon::ResizeNwSe),
            (Rect::from_min_max(r.left_top(), Pos2::new(r.left() + g, r.bottom())), ResizeDirection::West, CursorIcon::ResizeHorizontal),
            (Rect::from_min_max(Pos2::new(r.right() - g, r.top()), r.right_bottom()), ResizeDirection::East, CursorIcon::ResizeHorizontal),
            (Rect::from_min_max(Pos2::new(r.left(), r.bottom() - g), r.right_bottom()), ResizeDirection::South, CursorIcon::ResizeVertical),
            (Rect::from_min_max(r.left_top(), Pos2::new(r.right(), r.top() + if self.passthrough { BAND } else { 3.0 })), ResizeDirection::North, CursorIcon::ResizeVertical),
        ];
        for (i, (zone, dir, cur)) in zones.into_iter().enumerate() {
            let resp = ui.interact(zone, Id::new(("grip", i)), Sense::drag());
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(cur);
            }
            if resp.drag_started_by(egui::PointerButton::Primary) && ui.input(|i| i.pointer.primary_down() && !i.pointer.secondary_down()) {
                ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(dir));
            }
        }
    }

    /// The small view: one big number fitted edge to edge, one quiet line under it when there is room.
    pub fn compact_ui(&mut self, ui: &mut Ui, r: Rect) {
        let pal = self.pal;
        let ctx = ui.ctx().clone();
        let now_t = ui.input(|i| i.time);
        let o = self.opacity.clamp(MINI_MIN_OPACITY, 1.0);
        // click-through + cursor over the body: get out of the way so what is underneath shows
        let ghost = ctx.animate_bool_with_time(Id::new("ghost"), self.ghost, 0.18);
        // the background may all but vanish; the digits keep a readable floor
        let bg_a = o * (1.0 - 0.9 * ghost);
        // below ~15 % the digits get a soft halo so they stay legible on any wallpaper
        let halo = ((0.15 - o) / 0.08).clamp(0.0, 1.0) * (1.0 - ghost);
        let text_a = (0.45 + 0.55 * o).max(0.5 + 0.22 * halo) * (1.0 - 0.78 * ghost);

        let bg = ui.interact(r, Id::new("compact-bg"), Sense::click_and_drag());
        // the clock is glass too: light follows the pointer, a press gives a little
        let touch = glass::touch(ui, bg.id, bg.hovered() && !self.passthrough, bg.is_pointer_button_down_on() && !self.passthrough);

        // our own background: the OS backdrop is switched off in this mode so opacity is real
        {
            let mut p = ui.painter().clone();
            let rad = 8.0;
            let give = 2.5 * touch.press.max(0.0);
            let br = r.shrink(give);
            if pal.glass {
                let tint = if pal.dark { Color32::from_rgba_unmultiplied(18, 18, 24, (190.0 * bg_a) as u8) } else { Color32::from_rgba_unmultiplied(246, 246, 250, (200.0 * bg_a) as u8) };
                p.rect_filled(br, rad as u8, tint);
                p.set_opacity((bg_a * 1.6).min(1.0));
                glass::panel_t(&p, br.shrink(0.5), rad, pal.dark, 0.0, &touch);
            } else {
                let c = pal.solid_bg;
                p.rect_filled(br, rad as u8, Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (245.0 * bg_a) as u8));
                if touch.hover > 0.0 {
                    p.rect_filled(br, rad as u8, pal.hover.gamma_multiply(0.5 * touch.hover * bg_a.max(0.3)));
                }
                p.rect_stroke(br.shrink(0.5), rad as u8, Stroke::new(1.0, pal.card_stroke.gamma_multiply(bg_a)), egui::StrokeKind::Inside);
            }
        }

        if bg.drag_started_by(egui::PointerButton::Primary) && ui.input(|i| i.pointer.primary_down()) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if bg.double_clicked() {
            self.toggle_mini(&ctx, true);
        }
        if bg.secondary_clicked() {
            self.context_menu = true;
        }
        // wheel over the clock = opacity
        if ui.rect_contains_pointer(r) {
            let mut d = 0.0;
            ui.input(|i| {
                for e in &i.events {
                    if let egui::Event::MouseWheel { unit, delta, .. } = e {
                        d += match unit {
                            egui::MouseWheelUnit::Point => delta.y / 400.0,
                            _ => delta.y * 0.05,
                        };
                    }
                }
            });
            if d != 0.0 {
                self.opacity = (self.opacity + d).clamp(MINI_MIN_OPACITY, 1.0);
                self.opacity_shown = now_t;
            }
        }
        let hover = ctx.animate_bool_with_time(Id::new("compact-hover"), ui.rect_contains_pointer(r) && !self.passthrough, 0.2);

        // ---- what to show
        let cd = self.countdown();
        let now = Instant::now();
        let (main, sub, main_col, sub_col, progress) = match cd {
            Countdown::Running { .. } | Countdown::Paused { .. } | Countdown::Done { .. } => {
                let (left, total, running, done) = match cd {
                    Countdown::Running { end, total } => (end.saturating_duration_since(now), total, true, false),
                    Countdown::Paused { left, total } => (left, total, false, false),
                    Countdown::Done { total } => (Duration::ZERO, total, false, true),
                    Countdown::Idle => unreachable!(),
                };
                let t = now_t as f32;
                let resting = matches!(self.cycle(), Some(c) if c.phase == crate::timer::Phase::Rest);
                let col = if done {
                    lerp_color(pal.accent, pal.text, 0.5 + 0.5 * (t * 3.2).sin())
                } else if running {
                    pal.text
                } else {
                    pal.text2
                };
                let sub = if done {
                    t_("时间到", "Time's up")
                } else if running {
                    let end = Local::now() + chrono::Duration::milliseconds(left.as_millis() as i64);
                    let e = i18n::ends(&end.format("%H:%M").to_string());
                    match self.cycle() {
                        Some(c) => format!("{} · {}", c.label(), e),
                        None => e,
                    }
                } else {
                    t_("已暂停", "Paused")
                };
                let frac = if done || total.is_zero() { 1.0 } else { left.as_secs_f32() / total.as_secs_f32() };
                if bg.clicked() {
                    let next = match cd {
                        Countdown::Running { end, total } => Countdown::Paused { left: end.saturating_duration_since(now), total },
                        Countdown::Paused { left, total } => Countdown::Running { end: now + left, total },
                        _ => Countdown::Idle,
                    };
                    if next == Countdown::Idle {
                        self.start(next, None);
                    } else {
                        self.set_countdown(next);
                    }
                }
                let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
                if running || done {
                    ctx.request_repaint_after(Duration::from_millis(if done { 50 } else if focused { 100 } else { 250 }));
                }
                let text = fmt_dur(if done { Duration::ZERO } else { left + Duration::from_millis(999) });
                (text, sub, col, if resting { pal.rest } else { pal.text3 }, Some((frac, resting)))
            }
            Countdown::Idle => {
                let lnow = Local::now();
                let text = format!("{:02}:{:02}", lnow.hour(), lnow.minute());
                let s = self.sleep;
                let n = lnow.naive_local();
                let until_m = ((next_at(s.bed(), n) - n).num_seconds() + 59) / 60;
                let past = 1440 - until_m;
                let late = past > 0 && past < s.dur as i64;
                let sub = if late {
                    let left = s.dur as i64 - past;
                    format!("{} {}:{:02}", t("现在睡还能睡", "Sleep now for"), left / 60, left % 60)
                } else if s.enabled || until_m < 180 {
                    if en() {
                        format!("Bed {} · in {}:{:02}", fmt_hm(s.bed()), until_m / 60, until_m % 60)
                    } else {
                        format!("{} 入睡 · 还有 {}:{:02}", fmt_hm(s.bed()), until_m / 60, until_m % 60)
                    }
                } else {
                    lnow.format("%m/%d").to_string()
                };
                let secs = 60 - lnow.second() as u64;
                ctx.request_repaint_after(Duration::from_secs(secs.max(1)));
                (text, sub, pal.text, if late { pal.accent } else { pal.text3 }, None)
            }
        };

        // ---- fit the number to the window, edge to edge
        ui.set_opacity(text_a);
        let p = ui.painter().clone();
        let w100 = widgets::digits_width(ui, &main, theme::light(100.0));
        // Noto's digits are ~0.72 em tall and sit ~0.06 em below the line-box centre
        let two_lines = r.height() >= 58.0;
        let small = (r.height() * 0.16).clamp(9.5, 13.0);
        let gap = if two_lines { small * 1.5 } else { 0.0 };
        let pad = (r.height() * 0.12).clamp(3.0, 10.0);
        let avail_h = (r.height() - gap - pad * 2.0).max(8.0);
        let big = ((r.width() - 12.0) * 100.0 / w100).min(avail_h / 0.74).clamp(10.0, 220.0);
        let block = big * 0.74 + gap;
        let top = r.center().y - block * 0.5;
        let main_y = top + big * 0.37 - big * 0.06;
        let halo_col = if pal.dark { Color32::from_black_alpha(150) } else { Color32::from_white_alpha(235) };
        if halo > 0.0 {
            // soft outline: faint copies of the digits stamped around them in the opposite tone.
            // Each copy is weak so they only add up to a glow at the rim.
            ui.set_opacity(1.0);
            let hc = halo_col.gamma_multiply(0.16 * halo);
            let rad = (big / 50.0).clamp(1.0, 2.0);
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::FRAC_PI_4;
                widgets::digits(ui, Pos2::new(r.center().x + rad * a.cos(), main_y + rad * a.sin()), &main, theme::light(big), hc);
            }
            ui.set_opacity(text_a);
        }
        widgets::digits(ui, Pos2::new(r.center().x, main_y), &main, theme::light(big), main_col);
        if two_lines {
            let at = Pos2::new(r.center().x, top + big * 0.74 + small * 0.85);
            if halo > 0.0 {
                let hc = halo_col.gamma_multiply(0.14 * halo / text_a);
                for d in [Vec2::new(1.0, 0.0), Vec2::new(-1.0, 0.0), Vec2::new(0.0, 1.0), Vec2::new(0.0, -1.0)] {
                    p.text(at + d, Align2::CENTER_CENTER, &sub, theme::regular(small), hc);
                }
            }
            p.text(at, Align2::CENTER_CENTER, sub, theme::regular(small), sub_col);
        }
        if let Some((frac, resting)) = progress {
            let y = r.bottom() - 2.5;
            let (x0, x1) = (r.left() + 8.0, r.right() - 8.0);
            p.line_segment([Pos2::new(x0, y), Pos2::new(x1, y)], Stroke::new(1.5, pal.track));
            let xe = x0 + (x1 - x0) * frac;
            let col = if resting { pal.rest } else { pal.accent };
            p.line_segment([Pos2::new(x0, y), Pos2::new(xe, y)], Stroke::new(1.5, col));
        }

        // brief opacity read-out while scrolling
        let since = now_t - self.opacity_shown;
        if since < 1.2 {
            let a = (1.0 - (since as f32 - 0.8).max(0.0) / 0.4).clamp(0.0, 1.0);
            p.text(Pos2::new(r.left() + 8.0, r.top() + 9.0), Align2::LEFT_CENTER, format!("{}%", (self.opacity * 100.0).round()), theme::regular(10.5), pal.text2.gamma_multiply(a));
            ctx.request_repaint();
        }
        ui.set_opacity(1.0);

        // hover-only controls, top-right, so the clock stays clean
        if hover > 0.01 && r.width() >= 140.0 {
            let w = 22.0;
            let mut x = r.right() - 3.0;
            let mut slot = || {
                x -= w;
                Rect::from_min_size(Pos2::new(x, r.top() + 3.0), Vec2::new(w, 20.0))
            };
            let close = slot();
            let expand = slot();
            let pin = slot();
            if cap_button(ui, &pal, close, Glyph::Close, false, hover) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            if cap_button(ui, &pal, expand, Glyph::Expand, false, hover) {
                self.toggle_mini(&ctx, true);
            }
            if cap_button(ui, &pal, pin, Glyph::Pin, self.pinned, hover) {
                let on = !self.pinned;
                self.set_pinned(&ctx, on);
            }
        } else if self.pinned {
            p.circle_filled(Pos2::new(r.right() - 6.0, r.top() + 6.0), 1.6, pal.accent.gamma_multiply(0.8 * text_a));
        }
    }
}

fn t_(zh: &'static str, en_s: &'static str) -> String {
    t(zh, en_s).to_string()
}
