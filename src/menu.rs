//! The one menu: opened from the tray icon and by right-clicking the window.
//! Drawn with the same widgets as the app so it looks like part of it.
//! Two pages: the everyday one, and 设置 for things set once.

use crate::glass;
use crate::i18n::t;
use crate::theme::{self, Pal};
use crate::widgets::{self, lerp_color, Icon};
use egui::*;

#[derive(Clone, Debug)]
pub enum Msg {
    Show,
    Toggle,
    Quit,
    Autostart,
    Style(usize),
    Passthrough,
    Pin,
    /// mini clock opacity
    Opacity(f32),
    /// full window opacity
    BigOpacity(f32),
    TextTheme(usize),
    Lang(usize),
    Shadow,
    /// full window: how much backdrop colour shows through
    Tint(f32),
    UnpassDone,
    StartCountdown,
    StartFocus,
    /// switch between the full window and the mini clock
    Mini,
    Hide,
    /// open the menu at this physical screen point
    Menu(i32, i32),
}

#[derive(Clone, Copy)]
pub struct Model {
    pub compact: bool,
    pub visible: bool,
    pub pinned: bool,
    pub passthrough: bool,
    pub autostart: bool,
    pub style: usize,
    pub opacity: f32,
    pub big_opacity: f32,
    pub text_theme: usize,
    pub lang: usize,
    pub shadow: bool,
    pub tint: f32,
    pub unpass_done: bool,
    /// countdown length the quick-start row would use (seconds), and focus minutes
    pub cd_secs: u64,
    pub focus_min: u32,
    /// 0 = main, 1 = settings
    pub page: usize,
}

pub const WIDTH: f32 = 292.0;
const ROW: f32 = 38.0;
const QUICK: f32 = 44.0;
const ACT: f32 = 32.0;
const PAD: f32 = 6.0;
const SEP: f32 = 9.0;

pub fn height(m: &Model) -> f32 {
    if m.page == 1 {
        return PAD * 2.0 + ACT + 4.0 + 7.0 * ROW;
    }
    let quick = if m.compact { QUICK + 4.0 } else { 0.0 };
    PAD * 2.0 + quick + 3.0 * ROW + SEP + 4.0 * ACT
}

fn surface(p: &Painter, pal: &Pal, full: Rect) {
    // matches the corner DWM gives the popup window
    let rad = 8.0;
    // the OS acrylic is underneath; a tint keeps text readable on any wallpaper
    if pal.glass {
        let tint = if pal.dark { Color32::from_rgba_unmultiplied(24, 24, 30, 150) } else { Color32::from_rgba_unmultiplied(250, 250, 252, 150) };
        p.rect_filled(full, rad as u8, tint);
        glass::panel(p, full.shrink(0.5), rad, pal.dark, 0.0);
    } else {
        let c = pal.solid_bg;
        p.rect_filled(full, rad as u8, Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 215));
        p.rect_stroke(full.shrink(0.5), rad as u8, Stroke::new(1.0, pal.card_stroke), StrokeKind::Inside);
    }
}

/// Row highlight. Glass: a pane of glass lights up under the pointer, follows it, and gives
/// under a press. `rest` is a resting level (the quick-start halves always show a little).
/// Returns the hover amount for text colouring.
fn hover_fill(ui: &Ui, pal: &Pal, r: Rect, resp: &Response, rest: f32) -> f32 {
    let t = glass::touch(ui, resp.id, resp.hovered(), resp.is_pointer_button_down_on());
    let h = (rest + t.hover * (1.0 - rest * 0.4)).min(1.4);
    if h <= 0.0 && t.glow <= 0.0 {
        return t.hover;
    }
    let (sx, sy) = t.squish();
    let rr = Rect::from_center_size(r.center(), Vec2::new(r.width() * (1.0 - (1.0 - sx) * 0.4), r.height() * sy));
    if pal.glass {
        let c = pal.hover.gamma_multiply(h * 1.1);
        let mut tt = t;
        tt.hover = t.hover;
        glass::pill(ui.painter(), rr, 9.0, pal.dark, (c, pal.hover.gamma_multiply(h * 0.6)), None, &tt);
    } else {
        ui.painter().rect_filled(rr, 6, pal.hover.gamma_multiply(h + 0.3 * t.glow));
    }
    t.hover
}

/// Draws the menu into `ui` (which covers the whole popup). Returns the messages to apply
/// and whether the menu should close.
pub fn draw(ui: &mut Ui, pal: &Pal, m: &mut Model) -> (Vec<Msg>, bool) {
    let full = ui.max_rect();
    let p = ui.painter().clone();
    surface(&p, pal, full);
    let mut out = Vec::new();
    let mut close = false;
    let x0 = full.left() + PAD;
    let x1 = full.right() - PAD;
    let mut y = full.top() + PAD;
    let label = |p: &Painter, y: f32, h: f32, s: &str| {
        p.text(Pos2::new(x0 + 12.0, y + h * 0.5), Align2::LEFT_CENTER, s, theme::regular(13.5), pal.text);
    };

    let toggle_row = |ui: &mut Ui, y: &mut f32, name: &str, on: bool, msg: Msg, out: &mut Vec<Msg>| {
        let r = Rect::from_min_max(Pos2::new(x0, *y), Pos2::new(x1, *y + ROW));
        let row = ui.interact(r, Id::new(("row", name)), Sense::click());
        hover_fill(ui, pal, r.shrink2(Vec2::new(0.0, 2.0)), &row, 0.0);
        label(ui.painter(), *y, ROW, name);
        let tr = Rect::from_min_size(Pos2::new(x1 - 12.0 - 42.0, r.center().y - 11.0), Vec2::new(42.0, 22.0));
        let mut v = on;
        let tg = ui.put(tr, |ui: &mut Ui| widgets::toggle(ui, pal, &mut v));
        if row.clicked() && !tg.clicked() {
            v = !v;
        }
        if v != on {
            out.push(msg);
        }
        *y += ROW;
        v
    };
    let seg_row = |ui: &mut Ui, y: &mut f32, name: &str, id: &str, opts: &[&str], sel: usize| -> usize {
        label(ui.painter(), *y, ROW, name);
        let w = if opts.len() > 2 { 150.0 } else { 116.0 };
        let sr = Rect::from_min_size(Pos2::new(x1 - 8.0 - w, *y + (ROW - 28.0) * 0.5), Vec2::new(w, 28.0));
        let mut s = sel;
        ui.put(sr, |ui: &mut Ui| {
            widgets::segmented(ui, pal, id, opts, &mut s, w, 28.0);
            ui.allocate_response(Vec2::ZERO, Sense::hover())
        });
        *y += ROW;
        s
    };

    if m.page == 1 {
        // ---- settings
        let r = Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + ACT));
        let back = ui.interact(r, Id::new("back"), Sense::click());
        let h = hover_fill(ui, pal, r.shrink2(Vec2::new(0.0, 1.0)), &back, 0.0);
        let cy = r.center().y;
        let s = Stroke::new(1.4, lerp_color(pal.text2, pal.text, h));
        let cx = x0 + 16.0;
        p.line_segment([Pos2::new(cx + 3.0, cy - 5.0), Pos2::new(cx - 2.0, cy)], s);
        p.line_segment([Pos2::new(cx - 2.0, cy), Pos2::new(cx + 3.0, cy + 5.0)], s);
        p.text(Pos2::new(x0 + 30.0, cy), Align2::LEFT_CENTER, t("设置", "Settings"), theme::medium(13.5), pal.text);
        if back.clicked() || ui.input(|i| i.key_pressed(Key::Backspace)) {
            m.page = 0;
        }
        y += ACT + 4.0;
        m.autostart = toggle_row(ui, &mut y, t("开机启动", "Start with Windows"), m.autostart, Msg::Autostart, &mut out);
        m.shadow = toggle_row(ui, &mut y, t("迷你时钟阴影", "Mini clock shadow"), m.shadow, Msg::Shadow, &mut out);
        m.unpass_done = toggle_row(ui, &mut y, t("结束后临时取消穿透", "Pause click-through when done"), m.unpass_done, Msg::UnpassDone, &mut out);
        if let Some(v) = slider_row(ui, pal, x0, x1, &mut y, t("背景透色", "Backdrop tint"), "tint-slider", 0.0, m.tint) {
            m.tint = v;
            out.push(Msg::Tint(v));
        }
        let s = seg_row(ui, &mut y, t("外观", "Style"), "menu-style", &[t("标准", "Fluent"), t("玻璃", "Glass")], m.style);
        if s != m.style {
            m.style = s;
            out.push(Msg::Style(s));
        }
        let s = seg_row(ui, &mut y, t("文字", "Text"), "menu-text", &[t("自动", "Auto"), t("深色", "Dark"), t("浅色", "Light")], m.text_theme);
        if s != m.text_theme {
            m.text_theme = s;
            out.push(Msg::TextTheme(s));
        }
        let s = seg_row(ui, &mut y, t("语言", "Language"), "menu-lang", &[t("自动", "Auto"), "中文", "EN"], m.lang);
        if s != m.lang {
            m.lang = s;
            out.push(Msg::Lang(s));
        }
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            close = true;
        }
        return (out, close);
    }

    // ---- quick start (mini clock): countdown | focus
    if m.compact {
        let r = Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + QUICK));
        let mid = r.center().x;
        let halves = [
            (Rect::from_min_max(r.min, Pos2::new(mid - 2.0, r.max.y)), Icon::Hourglass, pal.accent, t("倒计时", "Timer"), crate::timer::fmt_dur(std::time::Duration::from_secs(m.cd_secs)), Msg::StartCountdown),
            (Rect::from_min_max(Pos2::new(mid + 2.0, r.min.y), r.max), Icon::Focus, pal.rest, t("专注", "Focus"), format!("{} {}", m.focus_min, t("分", "min")), Msg::StartFocus),
        ];
        for (i, (hr, icon, col, name, extra, msg)) in halves.into_iter().enumerate() {
            let resp = ui.interact(hr, Id::new(("quick", i)), Sense::click());
            let cell = hr.shrink2(Vec2::new(0.0, 2.0));
            // resting tint so the two halves read as buttons
            let _h = hover_fill(ui, pal, cell, &resp, 0.6);
            let ic = Pos2::new(hr.left() + 20.0, hr.center().y);
            widgets::draw_icon(ui.painter(), ic, 4.8, icon, col);
            let tx = hr.left() + 34.0;
            let g = ui.painter().layout_no_wrap(name.to_string(), theme::medium(13.0), pal.text);
            let nw = g.size().x;
            ui.painter().text(Pos2::new(tx, hr.center().y), Align2::LEFT_CENTER, name, theme::medium(13.0), pal.text);
            ui.painter().text(Pos2::new(tx + nw + 5.0, hr.center().y + 0.5), Align2::LEFT_CENTER, extra, theme::regular(11.0), pal.text3);
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() {
                out.push(msg);
                close = true;
            }
        }
        y += QUICK + 4.0;
    }

    // ---- opacity: one value per window mode
    {
        let (min, cur) = if m.compact { (crate::chrome::MINI_MIN_OPACITY, m.opacity) } else { (crate::chrome::BIG_MIN_OPACITY, m.big_opacity) };
        if let Some(v) = slider_row(ui, pal, x0, x1, &mut y, t("透明度", "Opacity"), "op-slider", min, cur) {
            if m.compact {
                m.opacity = v;
                out.push(Msg::Opacity(v));
            } else {
                m.big_opacity = v;
                out.push(Msg::BigOpacity(v));
            }
        }
    }

    m.pinned = toggle_row(ui, &mut y, t("置顶", "Always on top"), m.pinned, Msg::Pin, &mut out);
    m.passthrough = toggle_row(ui, &mut y, t("鼠标穿透", "Click-through"), m.passthrough, Msg::Passthrough, &mut out);

    // separator
    y += 4.0;
    p.line_segment([Pos2::new(x0 + 10.0, y), Pos2::new(x1 - 10.0, y)], Stroke::new(1.0, pal.card_stroke));
    y += 5.0;

    // actions
    let action = |ui: &mut Ui, y: &mut f32, name: &str, danger: bool, chevron: bool| -> bool {
        let r = Rect::from_min_max(Pos2::new(x0, *y), Pos2::new(x1, *y + ACT));
        let resp = ui.interact(r, Id::new(("act", name)), Sense::click());
        let h = hover_fill(ui, pal, r.shrink2(Vec2::new(0.0, 1.0)), &resp, 0.0);
        let col = if danger { lerp_color(pal.text2, Color32::from_rgb(232, 80, 80), h) } else { lerp_color(pal.text2, pal.text, h) };
        ui.painter().text(Pos2::new(x0 + 12.0, r.center().y), Align2::LEFT_CENTER, name, theme::regular(13.5), col);
        if chevron {
            let cx = x1 - 16.0;
            let cy = r.center().y;
            let s = Stroke::new(1.3, pal.text3);
            ui.painter().line_segment([Pos2::new(cx - 2.5, cy - 4.5), Pos2::new(cx + 2.0, cy)], s);
            ui.painter().line_segment([Pos2::new(cx + 2.0, cy), Pos2::new(cx - 2.5, cy + 4.5)], s);
        }
        *y += ACT;
        resp.clicked()
    };
    if action(ui, &mut y, t("设置", "Settings"), false, true) {
        m.page = 1;
    }
    if action(ui, &mut y, if m.compact { t("展开窗口", "Full window") } else { t("迷你小时钟", "Mini clock") }, false, false) {
        out.push(Msg::Mini);
        close = true;
    }
    let (name, msg) = if m.visible { (t("隐藏到托盘", "Hide to tray"), Msg::Hide) } else { (t("显示窗口", "Show window"), Msg::Show) };
    if action(ui, &mut y, name, false, false) {
        out.push(msg);
        close = true;
    }
    if action(ui, &mut y, t("退出", "Quit"), true, false) {
        out.push(Msg::Quit);
        close = true;
    }

    if ui.input(|i| i.key_pressed(Key::Escape)) {
        close = true;
    }
    (out, close)
}

/// Continuous slider row, min..1 shown as a percentage; the wheel works anywhere on the row.
/// Returns the new value when it moved.
#[allow(clippy::too_many_arguments)]
fn slider_row(ui: &mut Ui, pal: &Pal, x0: f32, x1: f32, y: &mut f32, name: &str, id: &str, min: f32, cur: f32) -> Option<f32> {
    let p = ui.painter().clone();
    let r = Rect::from_min_max(Pos2::new(x0, *y), Pos2::new(x1, *y + ROW));
    p.text(Pos2::new(x0 + 12.0, r.center().y), Align2::LEFT_CENTER, name, theme::regular(13.5), pal.text);
    let lw = p.layout_no_wrap(name.to_string(), theme::regular(13.5), pal.text).size().x;
    let track = Rect::from_min_max(Pos2::new(x0 + 12.0 + lw + 16.0, r.center().y - 2.0), Pos2::new(x1 - 52.0, r.center().y + 2.0));
    let resp = ui.interact(Rect::from_min_max(Pos2::new(track.left() - 8.0, r.top()), Pos2::new(track.right() + 8.0, r.bottom())), Id::new(id), Sense::click_and_drag());
    let span = 1.0 - min;
    let mut v = cur;
    if let Some(pos) = resp.interact_pointer_pos() {
        if resp.dragged() || resp.clicked() || resp.is_pointer_button_down_on() {
            v = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0) * span + min;
        }
    }
    if ui.rect_contains_pointer(r) {
        let d = ui.input(|i| i.smooth_scroll_delta.y + i.smooth_scroll_delta.x);
        if d != 0.0 {
            v = (v + d / 500.0).clamp(min, 1.0);
        }
    }
    let tt = (v - min) / span;
    let xk = track.left() + track.width() * tt;
    p.rect_filled(track, 2, pal.track);
    p.rect_filled(Rect::from_min_max(track.min, Pos2::new(xk, track.max.y)), 2, pal.accent);
    if pal.glass {
        let tk = glass::touch(ui, resp.id, resp.hovered() || resp.dragged(), resp.is_pointer_button_down_on());
        glass::orb_t(&p, Pos2::new(xk, track.center().y), 8.0 + 1.5 * tk.glow, pal.dark, None, &tk);
    } else {
        p.circle_filled(Pos2::new(xk, track.center().y), 7.0, if pal.dark { Color32::from_gray(235) } else { Color32::WHITE });
        p.circle_stroke(Pos2::new(xk, track.center().y), 7.0, Stroke::new(1.0, pal.card_stroke));
        p.circle_filled(Pos2::new(xk, track.center().y), 3.5, pal.accent);
    }
    p.text(Pos2::new(x1 - 12.0, r.center().y), Align2::RIGHT_CENTER, format!("{}%", (v * 100.0).round()), theme::regular(12.5), pal.text2);
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    *y += ROW;
    ((v - cur).abs() > 1e-4).then_some(v)
}
