//! Window chrome drawn by us: title bar and the compact "mini clock" view.

use crate::glass;
use crate::i18n::{self, en, t};
use crate::theme::{self, Pal};
use crate::timer::{fmt_dur, fmt_hm, next_at, Countdown};
use crate::ui::View;
use crate::widgets::{self, lerp_color};
use chrono::{Local, Timelike};
use egui::viewport::WindowLevel;
use egui::{Align2, Color32, CornerRadius, CursorIcon, Id, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2, ViewportCommand};
use std::time::{Duration, Instant};

pub const TITLE_H: f32 = 40.0;
pub const FULL_SIZE: Vec2 = Vec2::new(380.0, 640.0);
/// the page below the title bar at zoom 1; a larger window scales it up uniformly
pub const CONTENT_SIZE: Vec2 = Vec2::new(380.0, 600.0);
pub const MAX_ZOOM: f32 = 1.75;
/// zoom moves in steps so text is rasterised at a handful of sizes, not one per resize pixel
pub const ZOOM_STEP: f32 = 0.05;
/// quick break length from the mini clock menu, minutes
pub const BREAK_MIN: u32 = 15;

/// Content zoom for a full window of `logical` size: the largest step at which the base page
/// still fits, 1 .. MAX_ZOOM. The mini clock (and the squeezed sizes) stay at 1.
pub fn content_zoom(logical: Vec2) -> f32 {
    if logical.y < 560.0 || logical.x < 330.0 {
        return 1.0;
    }
    let fit = (logical.x / CONTENT_SIZE.x).min((logical.y - TITLE_H) / CONTENT_SIZE.y);
    ((fit / ZOOM_STEP + 1e-3).floor() * ZOOM_STEP).clamp(1.0, MAX_ZOOM)
}
/// mini clock window, shadow margin included (the body is 166 × 68)
pub const MINI_SIZE: Vec2 = Vec2::new(166.0 + 2.0 * SHADOW_PAD, 68.0 + 2.0 * SHADOW_PAD);
/// transparent margin around the mini clock for its own soft shadow (logical px)
pub const SHADOW_PAD: f32 = 14.0;
/// resize band along the window edge (logical px); wider in click-through mode, where it is
/// the only part of the window that still catches the mouse
pub const BAND: f32 = 9.0;
pub const EDGE: f32 = 6.0;
/// corners are grabbed from further along each side
pub const CORNER: f32 = 14.0;
/// full window, standard style: share of the Mica colour that shows through; the rest is
/// covered with the neutral window tone
pub const DEFAULT_TINT: f32 = 0.6;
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

fn glyph(p: &egui::Painter, c: Pos2, g: Glyph, col: Color32, on: bool, accent: Color32, k: f32) {
    let s = Stroke::new(1.3 * k, col);
    let v = |x: f32, y: f32| Vec2::new(x * k, y * k);
    match g {
        Glyph::Pin => {
            // an upright pushpin: cap, tapered body, collar, needle
            let col_on = if on { accent } else { col };
            let st = Stroke::new(1.2 * k, col_on);
            let top = c.y - 6.5 * k;
            let collar = c.y + 1.5 * k;
            let body = vec![
                Pos2::new(c.x - 2.6 * k, top),
                Pos2::new(c.x + 2.6 * k, top),
                Pos2::new(c.x + 3.4 * k, collar),
                Pos2::new(c.x - 3.4 * k, collar),
            ];
            if on {
                p.add(Shape::convex_polygon(body, col_on, Stroke::NONE));
            } else {
                p.add(Shape::closed_line(body, st));
            }
            p.line_segment([Pos2::new(c.x - 4.0 * k, top), Pos2::new(c.x + 4.0 * k, top)], st);
            p.line_segment([Pos2::new(c.x - 5.2 * k, collar), Pos2::new(c.x + 5.2 * k, collar)], st);
            p.line_segment([Pos2::new(c.x, collar), Pos2::new(c.x, c.y + 7.0 * k)], st);
        }
        Glyph::Shrink => {
            // two corners pointing inwards
            for (sx, sy) in [(-1.0, -1.0), (1.0, 1.0)] {
                let corner = c + v(sx * 1.5, sy * 1.5);
                p.line_segment([corner, corner + v(sx * 4.0, 0.0)], s);
                p.line_segment([corner, corner + v(0.0, sy * 4.0)], s);
            }
            let _ = Pos2::ZERO;
        }
        Glyph::Expand => {
            for (sx, sy) in [(-1.0, -1.0), (1.0, 1.0)] {
                let corner = c + v(sx * 5.5, sy * 5.5);
                p.line_segment([corner, corner - v(sx * 4.0, 0.0)], s);
                p.line_segment([corner, corner - v(0.0, sy * 4.0)], s);
            }
        }
        Glyph::Minimize => {
            p.line_segment([c + v(-5.0, 0.0), c + v(5.0, 0.0)], s);
        }
        Glyph::Close => {
            p.line_segment([c + v(-4.5, -4.5), c + v(4.5, 4.5)], s);
            p.line_segment([c + v(4.5, -4.5), c + v(-4.5, 4.5)], s);
        }
    }
}

/// A flat caption button. Returns true when clicked.
fn cap_button(ui: &mut Ui, pal: &Pal, rect: Rect, g: Glyph, on: bool, alpha: f32, k: f32) -> bool {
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
        let r = rect.shrink2(Vec2::new(3.0 * k, 6.0 * k));
        if pal.glass {
            let pts = glass::rrect_points(r, 7.0 * k);
            glass::fill_vgrad(p, &pts, bg, bg.gamma_multiply(0.4));
            glass::rim(p, &pts, r.center(), k, Color32::from_white_alpha((60.0 * h) as u8), Color32::TRANSPARENT);
        } else {
            p.rect_filled(r, CornerRadius::same((5.0 * k).round() as u8), bg);
        }
    }
    let base = if g == Glyph::Close && h > 0.5 && !pal.glass { Color32::WHITE } else { lerp_color(pal.text2, pal.text, h) };
    glyph(p, rect.center(), g, base.gamma_multiply(alpha), on, pal.accent, k);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Default);
    }
    resp.clicked()
}

fn logo(p: &egui::Painter, c: Pos2, r: f32, col: Color32, accent: Color32, k: f32) {
    // a tiny dial: ring, one hand, accent tip
    let w = 1.4 * k;
    p.circle_stroke(c, r, Stroke::new(w, col));
    p.line_segment([c, c + Vec2::new(0.0, -r * 0.62)], Stroke::new(w, col));
    p.line_segment([c, c + Vec2::new(r * 0.45, r * 0.2)], Stroke::new(w, accent));
}

impl View {
    /// Mini clock's night line: time until bedtime, or, inside the night, the sleep still left.
    fn sleep_line(&self) -> String {
        let s = self.sleep;
        let n = Local::now().naive_local();
        let until_m = ((next_at(s.bed(), n) - n).num_seconds() + 59) / 60;
        let past = 1440 - until_m;
        if past > 0 && past < s.dur as i64 {
            let left = s.dur as i64 - past;
            format!("{} {}:{:02}", t("还能睡", "Sleep left"), left / 60, left % 60)
        } else {
            format!("{} {}:{:02}", t("离睡觉", "Bed in"), until_m / 60, until_m % 60)
        }
    }

    /// `compact`: the current mode. Each mode keeps its own place and size; the shell restores it.
    pub fn toggle_mini(&mut self, ctx: &egui::Context, compact: bool) {
        self.switch_to = Some(!compact);
        ctx.request_repaint();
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
        // the page below may be zoomed; the bar keeps its real size (k undoes the zoom)
        let k = tb.height() / TITLE_H;
        let ppp = ctx.pixels_per_point();
        let p = ui.painter();
        logo(p, Pos2::new(tb.left() + 20.0 * k, tb.center().y), 6.5 * k, pal.text2, pal.accent, k);
        p.text(Pos2::new(tb.left() + 34.0 * k, tb.center().y), Align2::LEFT_CENTER, "SlipTime", theme::regular(theme::quant(12.5 * k, ppp, 1.0)), pal.text2);

        let w = 44.0 * k;
        let mut x = tb.right();
        let next = |x: &mut f32| {
            *x -= w;
            Rect::from_min_size(Pos2::new(*x, tb.top()), Vec2::new(w, tb.height()))
        };
        let close = next(&mut x);
        let minimize = next(&mut x);
        let shrink = next(&mut x);
        let pin = next(&mut x);
        if cap_button(ui, &pal, close, Glyph::Close, false, 1.0, k) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if cap_button(ui, &pal, minimize, Glyph::Minimize, false, 1.0, k) {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
        if cap_button(ui, &pal, shrink, Glyph::Shrink, false, 1.0, k) {
            self.toggle_mini(&ctx, false);
        }
        if cap_button(ui, &pal, pin, Glyph::Pin, self.pinned, 1.0, k) {
            let on = !self.pinned;
            self.set_pinned(&ctx, on);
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
        // below ~15 % the digits get an edge so they stay legible on any wallpaper
        let halo = ((0.15 - o) / 0.08).clamp(0.0, 1.0) * (1.0 - ghost);
        let text_a = (0.45 + 0.55 * o).max(0.5 + 0.3 * halo) * (1.0 - 0.78 * ghost);

        // our own soft shadow, all the way round and a little deeper below, in a transparent
        // margin; gone entirely when switched off (the window then is just the clock)
        let r = if self.shadow { r.shrink(SHADOW_PAD) } else { r };
        let sh = if self.shadow { ((o - 0.3) / 0.3).clamp(0.0, 1.0) * (1.0 - ghost) } else { 0.0 };
        if sh > 0.0 {
            mini_shadow(ui.painter(), r, pal.dark, sh);
        }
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
                let resting = self.resting();
                let age = crate::ui::done_age(&ctx, done);
                let pulsing = age < crate::ui::PULSE_SECS;
                let col = if pulsing {
                    lerp_color(pal.accent, pal.text, 0.5 + 0.5 * (t * 3.2).sin())
                } else if done {
                    pal.accent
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
                if pulsing {
                    ctx.request_repaint_after(Duration::from_millis(50));
                } else if running {
                    // the digits change on the second; the bar only when it moves a pixel
                    let to_tick = left.subsec_millis() as u64 + 5;
                    let bar_px = ((r.width() - 16.0) * ctx.pixels_per_point()).max(1.0);
                    let px_ms = (total.as_millis() as f32 / bar_px) as u64;
                    ctx.request_repaint_after(Duration::from_millis(to_tick.min(px_ms.max(250))));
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

        // a countdown on screen while a bedtime is set: the night still gets a quiet line
        let night = if progress.is_some() && self.sleep.enabled { Some(self.sleep_line()) } else { None };

        // ---- fit the number to the window, edge to edge
        ui.set_opacity(text_a);
        let p = ui.painter().clone();
        let w100 = widgets::digits_width(ui, &main, theme::light(100.0));
        // Noto's digits are ~0.72 em tall and sit ~0.06 em below the line-box centre
        let two_lines = r.height() >= 58.0;
        let small = theme::quant((r.height() * 0.16).clamp(9.5, 13.0), ctx.pixels_per_point(), 1.0);
        let gap = if two_lines { small * 1.5 } else { 0.0 };
        let pad = (r.height() * 0.12).clamp(3.0, 10.0);
        let avail_h = (r.height() - gap - pad * 2.0).max(8.0);
        let big = theme::quant(((r.width() - 12.0) * 100.0 / w100).min(avail_h / 0.74).clamp(10.0, 220.0), ctx.pixels_per_point(), 2.0);
        let mut block = big * 0.74 + gap;
        // third line only in room the digits leave unused (a window taller than the number
        // needs) and only when it fits the width: it never shrinks the clock
        let ppp = ctx.pixels_per_point();
        let tiny = theme::quant(small * 0.84, ppp, 1.0).min(small - 1.0 / ppp).max(8.0);
        let night = night.filter(|line| {
            let spare = r.height() - pad * 2.0 - block;
            let w = p.layout_no_wrap(line.clone(), theme::regular(tiny), Color32::WHITE).size().x;
            two_lines && spare >= tiny * 1.7 && w <= r.width() - 16.0
        });
        if night.is_some() {
            block += tiny * 1.45;
            ctx.request_repaint_after(Duration::from_secs(30));
        }
        let top = r.center().y - block * 0.5;
        let main_y = top + big * 0.37 - big * 0.06;
        // faint clock: a thin bevel on one side of the strokes, not a ring around them.
        // Light digits catch a lemon-tinted edge above-left, dark digits a white edge below.
        let (edge, dir) = if pal.dark {
            (Color32::from_rgb(255, 236, 110), Vec2::new(-0.55, -0.85))
        } else {
            (Color32::WHITE, Vec2::new(0.25, 1.0))
        };
        if halo > 0.0 {
            // one faint copy nudged under the digits: only a hairline sliver shows past the strokes
            let d = (big / 60.0).clamp(0.6, 1.1);
            let a = if pal.dark { 0.42 } else { 0.7 };
            widgets::digits(ui, Pos2::new(r.center().x, main_y) + dir * d, &main, theme::light(big), edge.gamma_multiply((a * halo / text_a.max(0.1)).min(1.0)));
        }
        widgets::digits(ui, Pos2::new(r.center().x, main_y), &main, theme::light(big), main_col);
        if two_lines {
            let at = Pos2::new(r.center().x, top + big * 0.74 + small * 0.85);
            if halo > 0.0 {
                p.text(at + dir * 0.6, Align2::CENTER_CENTER, &sub, theme::regular(small), edge.gamma_multiply((0.3 * halo / text_a).min(1.0)));
            }
            p.text(at, Align2::CENTER_CENTER, sub, theme::regular(small), sub_col);
            if let Some(line) = night {
                let at = at + Vec2::new(0.0, small * 0.6 + tiny * 0.95);
                p.text(at, Align2::CENTER_CENTER, line, theme::regular(tiny), pal.text3.gamma_multiply(0.82));
            }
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
            if cap_button(ui, &pal, close, Glyph::Close, false, hover, 1.0) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            if cap_button(ui, &pal, expand, Glyph::Expand, false, hover, 1.0) {
                self.toggle_mini(&ctx, true);
            }
            if cap_button(ui, &pal, pin, Glyph::Pin, self.pinned, hover, 1.0) {
                let on = !self.pinned;
                self.set_pinned(&ctx, on);
            }
        }
    }
}

/// Soft wrap-around shadow for the mini clock body `r`: a wide faint layer plus a tighter
/// contact layer, both nudged down a little. Fits inside SHADOW_PAD.
pub fn mini_shadow(p: &egui::Painter, r: Rect, dark: bool, k: f32) {
    let (wide, near) = if dark { (90.0, 46.0) } else { (40.0, 20.0) };
    for (blur, dy, a) in [(12u8, 2i8, wide), (4, 1, near)] {
        let shadow = egui::epaint::Shadow { offset: [0, dy], blur, spread: 0, color: Color32::from_black_alpha((a * k) as u8) };
        p.add(shadow.as_shape(r, 8));
    }
}

fn t_(zh: &'static str, en_s: &'static str) -> String {
    t(zh, en_s).to_string()
}
