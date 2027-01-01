//! Everything that is drawn. Pure egui, no window/OS code, so it can also be rendered headless.

use crate::i18n::{self, en, t};
use crate::theme::{self, Pal};
use crate::timer::{self, fmt_dur, fmt_hm, next_at, Anchor, Countdown, Cycle, CycleCfg, Phase, SleepCfg};
use crate::widgets::{self, Icon, Wheel};
use chrono::{Duration as CDur, Local};
use egui::{Align, Align2, Color32, Key, Layout, Pos2, Rect, Ui, UiBuilder, Vec2};
use std::time::{Duration, Instant};

const PRESETS: [u32; 4] = [1, 25, 45, 120];
const COMBOS: [(u32, u32, &str); 4] = [(25, 5, "25 + 5"), (45, 10, "45 + 10"), (50, 10, "50 + 10"), (90, 20, "90 + 20")];
const LEADS: [u32; 3] = [0, 10, 30];

fn lead_label(m: u32, short: bool) -> String {
    match (m, en(), short) {
        (0, _, _) => t("准时", "On time").into(),
        (m, true, false) => format!("{m} min early"),
        (m, true, true) => format!("-{m} min"),
        (m, false, false) => format!("提前 {m} 分"),
        (m, false, true) => format!("提前{m}分"),
    }
}

fn preset_label(m: u32) -> String {
    if m >= 60 && m % 60 == 0 {
        format!("{} {}", m / 60, t("小时", "h"))
    } else {
        format!("{} {}", m, t("分", "min"))
    }
}

pub struct View {
    pub h: timer::Handle,
    pub tab: usize,
    pub cd: [usize; 3],
    pub sleep: SleepCfg,
    pub pal: Pal,
    pub accent: [u8; 3],
    pub translucent: bool,
    /// 0 = standard (Mica), 1 = glass (Acrylic + liquid glass controls)
    pub style: usize,
    pub pinned: bool,
    /// size to return to from the mini view
    pub full_size: Vec2,
    pub cycle_cfg: CycleCfg,
    pub focus_open: bool,
    /// mini view: own opacity (0.05..1), mouse passthrough, context-menu request
    pub opacity: f32,
    /// full window opacity (0.4..1), applied to the whole window by the shell
    pub big_opacity: f32,
    /// 0 = follow system, 1 = dark text (light surface), 2 = light text (dark surface)
    pub text_theme: usize,
    /// 0 = follow system, 1 = 中文, 2 = English
    pub lang: usize,
    /// system shadow under the mini clock
    pub shadow: bool,
    /// full window, standard style: how much backdrop colour shows through (0..1)
    pub tint: f32,
    /// when a countdown/phase ends, let clicks land on the window for a while even in click-through
    pub unpass_done: bool,
    /// click-through is suspended until this moment (set by the shell)
    pub pass_paused: bool,
    /// asked to switch mode (true = to the mini clock); the shell moves and sizes the window
    pub switch_to: Option<bool>,
    pub opacity_shown: f64,
    pub passthrough: bool,
    pub context_menu: bool,
    /// mini clock mode; written only by the shell (App::switch_mode), the one source of truth
    pub compact: bool,
    /// click-through: cursor on the catch band / over the body
    pub edge_hot: bool,
    pub ghost: bool,
    /// digits typed on the idle countdown (minutes), and when
    pub typed: String,
    pub typed_at: f64,
    /// content scale of the full window (egui zoom factor, set by the shell)
    pub zoom: f32,
    /// break nudge on/off
    pub nudge: bool,
    /// break nudge pulse on the mini clock: when it started
    pub pulse: Option<Instant>,
}

impl View {
    pub fn countdown(&self) -> Countdown {
        self.h.0.lock().unwrap().countdown
    }

    pub fn set_countdown(&self, c: Countdown) {
        let (lock, cv) = &*self.h;
        lock.lock().unwrap().countdown = c;
        cv.notify_all();
    }

    pub fn cycle(&self) -> Option<Cycle> {
        self.h.0.lock().unwrap().cycle
    }

    /// Start (or clear) a focus cycle together with its first countdown.
    pub fn start(&self, c: Countdown, cycle: Option<Cycle>) {
        let (lock, cv) = &*self.h;
        let mut g = lock.lock().unwrap();
        g.countdown = c;
        g.cycle = cycle;
        g.brk = false;
        cv.notify_all();
    }

    /// Leave a finished countdown's "done" face for idle (see timer::Shared::dismiss).
    pub fn dismiss_done(&mut self) {
        let (lock, cv) = &*self.h;
        lock.lock().unwrap().dismiss();
        cv.notify_all();
        self.pull_reset();
    }

    /// A finished timer went back to idle: its length returns to the picker.
    pub fn pull_reset(&mut self) {
        let Some(d) = self.h.0.lock().unwrap().reset_to.take() else { return };
        let s = d.as_secs() as usize;
        if s > 0 {
            self.cd = [(s / 3600).min(23), s / 60 % 60, s % 60];
        }
    }

    /// A plain countdown marked as a break.
    pub fn start_break(&self, total: Duration) {
        let (lock, cv) = &*self.h;
        let mut g = lock.lock().unwrap();
        g.countdown = Countdown::Running { end: Instant::now() + total, total };
        g.cycle = None;
        g.brk = true;
        cv.notify_all();
    }

    /// Current countdown is a break: a cycle's rest phase or a quick break.
    pub fn resting(&self) -> bool {
        let g = self.h.0.lock().unwrap();
        g.brk || matches!(g.cycle, Some(Cycle { phase: Phase::Rest, .. }))
    }

    pub fn start_cycle(&self) {
        self.start_cycle_with(self.cycle_cfg.focus);
    }

    /// A focus cycle whose focus phases last `focus` minutes this time (the saved cycle
    /// settings stay as they are).
    pub fn start_cycle_with(&self, focus: u32) {
        let cfg = timer::CycleCfg { focus: focus.max(1), ..self.cycle_cfg };
        let total = Duration::from_secs(cfg.focus as u64 * 60);
        self.start(
            Countdown::Running { end: Instant::now() + total, total },
            Some(Cycle { cfg, round: 1, phase: Phase::Focus }),
        );
    }

    pub fn cd_total(&self) -> Duration {
        Duration::from_secs((self.cd[0] * 3600 + self.cd[1] * 60 + self.cd[2]) as u64)
    }

    pub fn sync_shared(&mut self) {
        let (lock, cv) = &*self.h;
        let mut g = lock.lock().unwrap();
        let dark = self.pal.dark;
        if g.sleep != self.sleep || g.dark != dark || g.accent != self.accent {
            g.sleep = self.sleep;
            g.dark = dark;
            g.accent = self.accent;
            cv.notify_all();
        }
    }

    /// Draws the whole window. Returns the window title it wants.
    pub fn draw(&mut self, ui: &mut Ui) -> String {
        self.pull_reset();
        let pal = self.pal;
        let full = ui.max_rect();
        // layout points are zoomed in the full window; the mode itself belongs to the shell
        let z = self.zoom.max(1.0);
        let compact = self.compact;
        if ui.input(|i| i.pointer.secondary_clicked()) {
            self.context_menu = true;
        }
        if !self.translucent && !compact {
            ui.painter().rect_filled(full, 0.0, pal.solid_bg);
        } else if !compact && !pal.glass && self.tint < 1.0 {
            // Mica carries a lot of the wallpaper's colour; a neutral cover calms it
            let c = pal.solid_bg;
            ui.painter().rect_filled(full, 0.0, Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), ((1.0 - self.tint) * 255.0).round() as u8));
        }
        if pal.glass && !compact {
            // a whisper of depth over the blurred desktop: light from above, dusk below
            let pts = [full.left_top(), full.right_top(), full.right_bottom(), full.left_bottom()];
            let (t, b) = if pal.dark {
                (Color32::from_white_alpha(10), Color32::from_black_alpha(46))
            } else {
                (Color32::from_white_alpha(70), Color32::from_white_alpha(20))
            };
            crate::glass::fill_vgrad(ui.painter(), &pts, t, b);
        }

        if compact {
            self.compact_ui(ui, full);
            self.edge_overlay(ui, full);
            self.sync_shared();
            return self.window_title();
        }
        // a switch on its way may still show the old size for a frame
        if crate::chrome::big_sized(full.size() * z) {
            self.full_size = full.size() * z;
        }
        // empty space drags the window, like a title bar (controls drawn later sit on top)
        let bg = ui.interact(full, egui::Id::new("bg-drag"), egui::Sense::click_and_drag());
        if bg.drag_started_by(egui::PointerButton::Primary) && ui.input(|i| i.pointer.primary_down()) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        // the title bar keeps its real size whatever the zoom
        let tb = Rect::from_min_size(full.min, Vec2::new(full.width(), crate::chrome::TITLE_H / z));
        self.title_bar(ui, tb);
        // the page is laid out at its base size and centred in what is left
        let rest = Rect::from_min_max(Pos2::new(full.left(), tb.bottom()), full.max);
        let base = crate::chrome::CONTENT_SIZE;
        let full = Rect::from_center_size(rest.center(), Vec2::new(rest.width().min(base.x), rest.height().min(base.y)));

        // tabs
        let seg_w = 200.0;
        let seg = Rect::from_center_size(Pos2::new(full.center().x, full.top() + 18.0), Vec2::new(seg_w, 34.0));
        at(ui, seg, |ui| widgets::segmented(ui, &pal, "tabs", &[t("倒计时", "Timer"), t("睡眠", "Sleep")], &mut self.tab, seg_w, 34.0));
        let body = Rect::from_min_max(Pos2::new(full.left(), seg.bottom() + 8.0), full.max);

        if ui.input(|i| i.key_pressed(Key::Tab) && i.modifiers.ctrl) {
            self.tab = 1 - self.tab;
        }

        match self.tab {
            0 => self.countdown_ui(ui, body),
            _ => self.sleep_ui(ui, body),
        }
        self.sync_shared();
        self.window_title()
    }

    /// Click-through mode (mini clock only): the corners that still catch the mouse show small
    /// brackets while the cursor is on one, just enough to read as "something you can grab".
    fn edge_overlay(&self, ui: &mut Ui, r: Rect) {
        let k = ui.ctx().animate_bool_with_time(egui::Id::new("edge-hot"), self.passthrough && self.edge_hot, 0.15);
        if k <= 0.0 {
            return;
        }
        let r = if self.shadow { r.shrink(crate::chrome::SHADOW_PAD) } else { r };
        let c = crate::chrome::HOT_CORNER.min(r.width() / 3.0).min(r.height() / 3.0);
        let col = if self.pal.dark { Color32::from_white_alpha((110.0 * k) as u8) } else { Color32::from_black_alpha((90.0 * k) as u8) };
        let s = egui::Stroke::new(2.0, col);
        let p = ui.painter();
        let i = 1.5;
        for (x, y, dx, dy) in [(r.left() + i, r.top() + i, 1.0, 1.0), (r.right() - i, r.top() + i, -1.0, 1.0), (r.left() + i, r.bottom() - i, 1.0, -1.0), (r.right() - i, r.bottom() - i, -1.0, -1.0)] {
            let o = Pos2::new(x, y);
            p.line_segment([o, Pos2::new(x + dx * c, y)], s);
            p.line_segment([o, Pos2::new(x, y + dy * c)], s);
        }
    }

    /// Typing digits on the idle countdown sets minutes directly (90 -> 1:30:00).
    fn typed_minutes(&mut self, ui: &Ui) {
        let now = ui.input(|i| i.time);
        let mut changed = false;
        ui.input(|i| {
            for e in &i.events {
                match e {
                    egui::Event::Text(t) => {
                        for ch in t.chars().filter(|c| c.is_ascii_digit()) {
                            if now - self.typed_at > 2.0 {
                                self.typed.clear();
                            }
                            if self.typed.len() < 4 {
                                self.typed.push(ch);
                            }
                            self.typed_at = now;
                            changed = true;
                        }
                    }
                    egui::Event::Key { key: Key::Backspace, pressed: true, .. } if now - self.typed_at < 2.0 && !self.typed.is_empty() => {
                        self.typed.pop();
                        self.typed_at = now;
                        changed = true;
                    }
                    _ => {}
                }
            }
        });
        if changed {
            let m = self.typed.parse::<usize>().unwrap_or(0).min(23 * 60 + 59);
            self.cd = [m / 60, m % 60, 0];
        }
    }

    /// The taskbar title mirrors a running countdown.
    fn window_title(&self) -> String {
        match self.countdown() {
            Countdown::Running { end, .. } => {
                format!("{} · SlipTime", fmt_dur(end.saturating_duration_since(Instant::now()) + Duration::from_millis(999)))
            }
            _ => "SlipTime".to_string(),
        }
    }

    fn countdown_ui(&mut self, ui: &mut Ui, body: Rect) {
        let pal = self.pal;
        let ctx = ui.ctx().clone();
        let cd = self.countdown();
        let cx = body.center().x;
        let space = ui.input(|i| i.key_pressed(Key::Space) || i.key_pressed(Key::Enter));
        let esc = ui.input(|i| i.key_pressed(Key::Escape));

        // the main button sits at the same spot in every state, so the hand never hunts for it
        let button_y = body.center().y + 150.0;
        match cd {
            Countdown::Idle if self.focus_open => {
                self.focus_sheet(ui, body);
            }
            Countdown::Idle => {
                self.typed_minutes(ui);
                // wheels
                let item_h = 38.0;
                let wy = button_y - 64.0 - 42.0 - 26.0 - item_h * 2.5;
                let ww = 76.0;
                let gap = 10.0;
                let total_w = ww * 3.0 + gap * 2.0;
                let x0 = cx - total_w * 0.5;
                widgets::wheel_band(ui, &pal, wy, x0 - 6.0, x0 + total_w + 6.0, item_h);
                let units = [t("时", "h"), t("分", "m"), t("秒", "s")];
                let ns = [24usize, 60, 60];
                for i in 0..3 {
                    let r = Rect::from_min_size(Pos2::new(x0 + i as f32 * (ww + gap), wy - item_h * 2.5), Vec2::new(ww, item_h * 5.0));
                    let mut v = self.cd[i];
                    at(ui, r, |ui| Wheel::new(("cd", i), ns[i]).unit(units[i]).show(ui, &pal, &mut v));
                    self.cd[i] = v;
                }

                // presets
                let chips_y = wy + item_h * 2.5 + 26.0;
                let row = Rect::from_center_size(Pos2::new(cx, chips_y), Vec2::new(body.width() - 24.0, 30.0));
                at(ui, row, |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let total_w: f32 = 6.0 * (PRESETS.len() - 1) as f32 + PRESETS.iter().map(|m| widgets::chip_width(ui, &preset_label(*m))).sum::<f32>();
                    ui.add_space(((ui.available_width() - total_w) * 0.5).max(0.0));
                    for m in PRESETS {
                        let sel = self.cd == [(m / 60) as usize, (m % 60) as usize, 0];
                        if widgets::chip(ui, &pal, &preset_label(m), sel).clicked() {
                            self.cd = [(m / 60) as usize, (m % 60) as usize, 0];
                        }
                    }
                });

                // focus cycle row
                let fy = chips_y + 42.0;
                self.focus_row(ui, Rect::from_center_size(Pos2::new(cx, fy), Vec2::new(250.0, 34.0)));

                // start
                let total = self.cd_total();
                let by = fy + 64.0;
                let br = Rect::from_center_size(Pos2::new(cx, by), Vec2::splat(68.0));
                let start = at(ui, br, |ui| widgets::round_button(ui, &pal, "start", Icon::Play, 68.0, true, !total.is_zero()));
                if (start.clicked() || (space && !self.focus_open)) && !total.is_zero() {
                    self.start(Countdown::Running { end: Instant::now() + total, total }, None);
                }
                if !total.is_zero() {
                    let end = Local::now() + CDur::seconds(total.as_secs() as i64);
                    let s = i18n::ends(&end.format("%H:%M").to_string());
                    ui.painter().text(Pos2::new(cx, by + 52.0), Align2::CENTER_CENTER, s, theme::regular(12.5), pal.text3);
                    // keep the preview clock honest
                    ctx.request_repaint_after(Duration::from_secs(1));
                }
            }
            Countdown::Running { .. } | Countdown::Paused { .. } | Countdown::Done { .. } => {
                let now = Instant::now();
                let (left, total, running, done) = match cd {
                    Countdown::Running { end, total } => (end.saturating_duration_since(now), total, true, false),
                    Countdown::Paused { left, total } => (left, total, false, false),
                    Countdown::Done { total } => (Duration::ZERO, total, false, true),
                    Countdown::Idle => unreachable!(),
                };
                let center = Pos2::new(cx, button_y - 182.0);
                let radius = 112.0;
                let frac = if total.is_zero() { 0.0 } else { left.as_secs_f32() / total.as_secs_f32() };
                let tm = ui.input(|i| i.time) as f32;
                let age = done_age(&ctx, done);
                let pulsing = age < PULSE_SECS;
                let glow = if pulsing { 0.5 + 0.5 * (tm * 3.2).sin() } else if done { 0.5 } else { 0.0 };
                let cycle = self.cycle();
                let resting = self.resting();
                let ring_pal = if resting { Pal { accent: pal.rest, ..pal } } else { pal };
                widgets::ring(ui, &ring_pal, center, radius, if done { 1.0 } else { frac }, 7.0, glow);
                let label = match cycle {
                    Some(c) => Some(c.label()),
                    None if resting => Some(i18n::t("休息", "Break").to_string()),
                    None => None,
                };
                if let Some(label) = label {
                    let col = if resting { pal.rest } else { pal.text2 };
                    ui.painter().text(center + Vec2::new(0.0, -46.0), Align2::CENTER_CENTER, label, theme::regular(13.0), col);
                }

                let shown = if done { Duration::ZERO } else { left + Duration::from_millis(999) };
                let text = fmt_dur(shown);
                let size = if text.len() > 5 { 44.0 } else { 54.0 };
                let col = if done { pal.accent } else if running { pal.text } else { pal.text2 };
                widgets::digits(ui, center + Vec2::new(0.0, -4.0), &text, theme::light(size), col);
                let sub = match cd {
                    Countdown::Running { .. } => {
                        let end = Local::now() + CDur::milliseconds(left.as_millis() as i64);
                        i18n::ends(&end.format("%H:%M").to_string())
                    }
                    Countdown::Paused { .. } => t("已暂停", "Paused").into(),
                    _ => t("时间到", "Time's up").into(),
                };
                ui.painter().text(center + Vec2::new(0.0, 40.0), Align2::CENTER_CENTER, sub, theme::regular(13.0), pal.text3);

                // controls
                let by = center.y + radius + 70.0;
                let main = Rect::from_center_size(Pos2::new(cx, by), Vec2::splat(68.0));
                let left_b = Rect::from_center_size(Pos2::new(cx - 92.0, by), Vec2::splat(48.0));
                let right_b = Rect::from_center_size(Pos2::new(cx + 92.0, by), Vec2::new(64.0, 30.0));

                let reset = at(ui, left_b, |ui| widgets::round_button(ui, &pal, "reset", Icon::Reset, 48.0, false, true));
                if reset.clicked() || esc {
                    if done {
                        self.dismiss_done();
                    } else {
                        self.start(Countdown::Idle, None);
                    }
                }
                let icon = if running { Icon::Pause } else { Icon::Play };
                let main_r = at(ui, main, |ui| widgets::round_button(ui, &pal, "main", icon, 68.0, true, true));
                if main_r.clicked() || space {
                    let next = match cd {
                        Countdown::Running { end, total } => Countdown::Paused { left: end.saturating_duration_since(now), total },
                        Countdown::Paused { left, total } => Countdown::Running { end: now + left, total },
                        Countdown::Done { total } => Countdown::Running { end: now + total, total },
                        Countdown::Idle => Countdown::Idle,
                    };
                    self.set_countdown(next);
                }
                if !done {
                    let plus = at(ui, right_b, |ui| widgets::chip(ui, &pal, t("+1 分", "+1 min"), false));
                    if plus.clicked() {
                        let m = Duration::from_secs(60);
                        let next = match self.countdown() {
                            Countdown::Running { end, total } => Countdown::Running { end: end + m, total: total + m },
                            Countdown::Paused { left, total } => Countdown::Paused { left: left + m, total: total + m },
                            c => c,
                        };
                        self.set_countdown(next);
                    }
                }

                // any other click leaves the finished face
                if done && matches!(self.countdown(), Countdown::Done { .. }) && ui.input(|i| i.pointer.any_click()) {
                    self.dismiss_done();
                }

                // smooth while you look at it, one frame a second otherwise
                let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
                if running || pulsing {
                    let ms = if focused || pulsing { 50 } else { left.subsec_millis() as u64 + 5 };
                    ctx.request_repaint_after(Duration::from_millis(ms));
                }
            }
        }
    }

    fn focus_row(&mut self, ui: &mut Ui, r: Rect) {
        let pal = self.pal;
        let c = self.cycle_cfg;
        let resp = ui.interact(r, egui::Id::new("focus-row"), egui::Sense::click());
        let touch = crate::glass::touch(ui, resp.id, resp.hovered(), resp.is_pointer_button_down_on());
        let h = touch.hover;
        let p = ui.painter();
        // the row gives a little under the finger, like a key
        let (sx, sy) = touch.squish();
        let sq = |k: f32| Rect::from_center_size(r.center(), Vec2::new(r.width() * (1.0 - (1.0 - sx) * k), r.height() * (1.0 - (1.0 - sy) * k)));
        let rr = sq(0.35);
        if pal.glass {
            if h > 0.0 {
                p.rect_filled(rr.shrink(1.0), egui::CornerRadius::same(16), pal.hover.gamma_multiply(h * 0.7));
            }
            crate::glass::panel_t(p, rr, rr.height() * 0.5, pal.dark, 0.0, &touch);
        } else {
            p.rect_filled(rr, egui::CornerRadius::same(17), widgets::lerp_color(pal.card, pal.hover, h));
            p.rect_stroke(rr, egui::CornerRadius::same(17), egui::Stroke::new(1.0, pal.card_stroke), egui::StrokeKind::Inside);
        }
        // two-tone mark: focus / rest
        let m = Pos2::new(r.left() + 20.0, r.center().y);
        p.circle_filled(m + Vec2::new(-3.0, 0.0), 4.0, pal.accent);
        p.circle_filled(m + Vec2::new(5.0, 0.0), 3.0, pal.rest);
        let rounds = if c.rounds == 0 { "∞".to_string() } else { format!("{}", c.rounds) };
        let text = if en() {
            format!("Focus {} · break {} · ×{}", c.focus, c.rest, rounds)
        } else {
            format!("专注 {} · 休息 {} · {} 轮", c.focus, c.rest, rounds)
        };
        p.text(Pos2::new(r.left() + 36.0, r.center().y), Align2::LEFT_CENTER, text, theme::regular(12.5), widgets::lerp_color(pal.text2, pal.text, h));
        // the pill starts the cycle; the gear opens its own settings sheet
        let pr = Rect::from_center_size(Pos2::new(r.right() - 19.0, r.center().y), Vec2::splat(28.0));
        let gear = at(ui, pr, |ui| widgets::round_button(ui, &pal, "focus-cfg", Icon::Gear, 28.0, false, true));
        if gear.clicked() {
            self.focus_open = true;
        } else if resp.clicked() && !ui.rect_contains_pointer(pr) {
            self.start_cycle();
        }
        if resp.hovered() && !ui.rect_contains_pointer(pr) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    fn focus_sheet(&mut self, ui: &mut Ui, body: Rect) {
        let pal = self.pal;
        let full = ui.max_rect();
        // dim + swallow clicks behind the sheet
        let veil = ui.interact(full, egui::Id::new("focus-veil"), egui::Sense::click());
        
        let r = Rect::from_center_size(Pos2::new(body.center().x, body.center().y + 10.0), Vec2::new(body.width() - 36.0, 318.0));
        if veil.clicked() && !ui.rect_contains_pointer(r) {
            self.focus_open = false;
        }
        if pal.glass {
            crate::glass::panel(ui.painter(), r, 24.0, pal.dark, 1.2);
            // the sheet needs to stay readable over anything: a touch of backing
            ui.painter().rect_filled(r.shrink(1.0), 23, if pal.dark { Color32::from_black_alpha(60) } else { Color32::from_white_alpha(90) });
            crate::glass::panel(ui.painter(), r, 24.0, pal.dark, 0.0);
        } else {
            ui.painter().rect_filled(r, 14, pal.solid_bg);
            widgets::card(ui, &pal, "focus", r);
        }
        let p = ui.painter();
        p.text(Pos2::new(r.left() + 20.0, r.top() + 26.0), Align2::LEFT_CENTER, t("专注循环", "Focus cycle"), theme::medium(15.0), pal.text);
        let done = at(ui, Rect::from_center_size(Pos2::new(r.right() - 38.0, r.top() + 26.0), Vec2::new(52.0, 28.0)), |ui| widgets::chip(ui, &pal, t("完成", "Done"), false));
        if done.clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
            self.focus_open = false;
        }

        // three wheels: focus minutes, rest minutes, rounds
        let c = &mut self.cycle_cfg;
        let wy = r.top() + 108.0;
        let cw = 70.0;
        let gap = 18.0;
        let x0 = r.center().x - (cw * 3.0 + gap * 2.0) * 0.5;
        widgets::wheel_band(ui, &pal, wy, x0 - 4.0, x0 + cw * 3.0 + gap * 2.0 + 4.0, 32.0);
        let mut f = ((c.focus.clamp(5, 180) - 5) / 5) as usize;
        let mut rs = (c.rest.clamp(1, 30) - 1) as usize;
        let mut rd = c.rounds.min(12) as usize;
        let col = |i: usize| Rect::from_min_size(Pos2::new(x0 + i as f32 * (cw + gap), wy - 48.0), Vec2::new(cw, 96.0));
        at(ui, col(0), |ui| Wheel::new("cy-focus", 36).compact().base(5).step(5).show(ui, &pal, &mut f));
        at(ui, col(1), |ui| Wheel::new("cy-rest", 30).compact().base(1).show(ui, &pal, &mut rs));
        at(ui, col(2), |ui| {
            Wheel::new("cy-rounds", 13)
                .compact()
                .fmt(|i| if i == 0 { "∞".to_string() } else { format!("{i}") })
                .show(ui, &pal, &mut rd)
        });
        c.focus = 5 + f as u32 * 5;
        c.rest = 1 + rs as u32;
        if rd as u32 != c.rounds {
            c.rounds = rd as u32;
            c.rounds_set = true;
        }
        let p = ui.painter();
        for (i, l) in [t("专注 分", "focus min"), t("休息 分", "break min"), t("轮", "rounds")].iter().enumerate() {
            p.text(Pos2::new(col(i).center().x, wy + 58.0), Align2::CENTER_CENTER, *l, theme::regular(11.5), pal.text3);
        }

        // common rhythms
        let row = Rect::from_center_size(Pos2::new(r.center().x, wy + 98.0), Vec2::new(r.width() - 24.0, 30.0));
        let cfg = *c;
        at(ui, row, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let total_w: f32 = 6.0 * 3.0 + COMBOS.iter().map(|(_, _, l)| widgets::chip_width(ui, l)).sum::<f32>();
            ui.add_space(((ui.available_width() - total_w) * 0.5).max(0.0));
            for (fo, re, label) in COMBOS {
                if widgets::chip(ui, &pal, label, cfg.focus == fo && cfg.rest == re).clicked() {
                    self.cycle_cfg.focus = fo;
                    self.cycle_cfg.rest = re;
                    // a rhythm alone runs until stopped, unless rounds were chosen by hand
                    if !self.cycle_cfg.rounds_set {
                        self.cycle_cfg.rounds = 0;
                    }
                }
            }
        });

        // start
        let br = Rect::from_center_size(Pos2::new(r.center().x, r.bottom() - 44.0), Vec2::splat(56.0));
        let go = at(ui, br, |ui| widgets::round_button(ui, &pal, "cycle-go", Icon::Play, 56.0, true, true));
        if go.clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
            self.focus_open = false;
            self.start_cycle();
        }
    }

    fn sleep_ui(&mut self, ui: &mut Ui, body: Rect) {
        let pal = self.pal;
        let cx = body.center().x;
        let mut s = self.sleep;

        // which end is fixed
        let mut anchor = if s.anchor == Anchor::Bed { 0 } else { 1 };
        let ar = Rect::from_center_size(Pos2::new(cx, body.top() + 22.0), Vec2::new(180.0, 30.0));
        let switched = at(ui, ar, |ui| widgets::segmented(ui, &pal, "anchor", &[t("几点睡", "Bedtime"), t("几点起", "Wake-up")], &mut anchor, 180.0, 30.0));
        if switched {
            // keep the same night: switch the fixed end to the other side
            let (bed, wake) = (s.bed(), s.wake());
            s.anchor = if anchor == 0 { Anchor::Bed } else { Anchor::Wake };
            s.time = if anchor == 0 { bed } else { wake };
        }

        // short window (just above the mini-clock threshold): first drop the night timeline,
        // then tighten the wheels, so every control keeps its full size and stays in view
        const NEED: f32 = 540.0;
        let short = (NEED - body.height()).max(0.0);
        let timeline = short <= 0.0;
        let card_h = if timeline { 112.0 } else { 56.0 };
        let short = (short - (112.0 - card_h)).max(0.0);
        let item_h = (38.0 - short / 6.0).max(28.0);
        let gap_y = (12.0 - short / 8.0).max(6.0);

        // time wheels
        let wy = ar.bottom() + 18.0 + item_h * 2.5;
        let ww = 76.0;
        let gap = 18.0;
        let x0 = cx - (ww * 2.0 + gap) * 0.5;
        widgets::wheel_band(ui, &pal, wy, x0 - 6.0, x0 + ww * 2.0 + gap + 6.0, item_h);
        ui.painter().text(Pos2::new(cx, wy - 2.0), Align2::CENTER_CENTER, ":", theme::medium(24.0), pal.text2);
        let key = if s.anchor == Anchor::Bed { "bed" } else { "wake" };
        let mut hh = (s.time / 60) as usize;
        let mut mm = (s.time % 60) as usize;
        let rh = Rect::from_min_size(Pos2::new(x0, wy - item_h * 2.5), Vec2::new(ww, item_h * 5.0));
        let rm = Rect::from_min_size(Pos2::new(x0 + ww + gap, wy - item_h * 2.5), Vec2::new(ww, item_h * 5.0));
        at(ui, rh, |ui| Wheel::new((key, "h"), 24).show(ui, &pal, &mut hh));
        at(ui, rm, |ui| Wheel::new((key, "m"), 60).show(ui, &pal, &mut mm));
        s.time = (hh * 60 + mm) as u32;

        // duration
        let dy = wy + item_h * 2.5 + gap_y;
        let drow = Rect::from_min_size(Pos2::new(body.left() + 20.0, dy), Vec2::new(body.width() - 40.0, 96.0));
        widgets::card(ui, &pal, "duration", drow);
        ui.painter().text(Pos2::new(drow.left() + 18.0, drow.center().y), Align2::LEFT_CENTER, t("睡多久", "Sleep for"), theme::regular(14.0), pal.text2);
        let mut dh = (s.dur / 60) as usize;
        let mut dm = ((s.dur % 60) / 5) as usize;
        let cw = 66.0;
        let dx1 = drow.right() - 16.0 - cw;
        let dx0 = dx1 - cw - 6.0;
        let rdh = Rect::from_min_size(Pos2::new(dx0, drow.center().y - 48.0), Vec2::new(cw, 96.0));
        let rdm = Rect::from_min_size(Pos2::new(dx1, drow.center().y - 48.0), Vec2::new(cw, 96.0));
        at(ui, rdh, |ui| Wheel::new("dur_h", 15).compact().no_wrap().unit(t("时", "h")).show(ui, &pal, &mut dh));
        at(ui, rdm, |ui| Wheel::new("dur_m", 12).compact().step(5).unit(t("分", "m")).show(ui, &pal, &mut dm));
        s.dur = (dh * 60 + dm * 5).max(5) as u32;

        // summary: how long until bed, and the night at a glance
        let sy = drow.bottom() + gap_y;
        let srect = Rect::from_min_size(Pos2::new(body.left() + 20.0, sy), Vec2::new(body.width() - 40.0, card_h));
        widgets::card(ui, &pal, "summary", srect);
        let now = Local::now().naive_local();
        let until = (next_at(s.bed(), now) - now).num_seconds();
        let until_m = (until + 59) / 60;
        // minutes already past bedtime tonight (if we are inside the planned sleep window)
        let past = 1440 - until_m;
        let late = until_m > 0 && past > 0 && past < s.dur as i64;
        let p = ui.painter();
        let (big, small, big_c) = if late {
            // past bedtime: show how much sleep is still possible before the wake time
            (hm_text(s.dur as i64 - past), t("现在睡还能睡", "Sleep now for"), pal.accent)
        } else {
            (hm_text(until_m), t("后入睡", "until bed"), pal.text)
        };
        let big_w = p.layout_no_wrap(big.clone(), theme::medium(22.0), pal.text).size().x;
        let small_w = p.layout_no_wrap(small.to_string(), theme::regular(13.0), pal.text3).size().x;
        // without the timeline the answer shares this line; a narrow card drops the label first
        let ppp = ui.ctx().pixels_per_point();
        let ans_f = theme::medium(theme::quant(24.0, ppp, 1.0));
        let ans = if s.anchor == Anchor::Wake { fmt_hm(s.bed()) } else { fmt_hm(s.wake()) };
        let ans_w = if timeline { 0.0 } else { p.layout_no_wrap(ans.clone(), ans_f.clone(), pal.accent).size().x + 16.0 };
        let label = 18.0 + big_w + 6.0 + small_w + ans_w + 18.0 <= srect.width();
        if late {
            let sw = if label { small_w + 6.0 } else { 0.0 };
            if label {
                p.text(Pos2::new(srect.left() + 18.0, srect.top() + 30.0), Align2::LEFT_CENTER, small, theme::regular(13.0), pal.text3);
            }
            p.text(Pos2::new(srect.left() + 18.0 + sw, srect.top() + 28.0), Align2::LEFT_CENTER, big, theme::medium(22.0), big_c);
        } else {
            p.text(Pos2::new(srect.left() + 18.0, srect.top() + 28.0), Align2::LEFT_CENTER, big, theme::medium(22.0), big_c);
            if label {
                p.text(Pos2::new(srect.left() + 24.0 + big_w, srect.top() + 30.0), Align2::LEFT_CENTER, small, theme::regular(13.0), pal.text3);
            }
        }
        if !timeline {
            p.text(Pos2::new(srect.right() - 18.0, srect.top() + 28.0), Align2::RIGHT_CENTER, ans, ans_f, pal.accent);
        }

        // the answer (the end that follows from the wheels) is the main figure: larger, in accent
        let key_f = theme::medium(theme::quant(30.0, ppp, 1.0));
        let other_f = theme::medium(theme::quant(19.0, ppp, 1.0));
        let (bed_s, wake_s) = (fmt_hm(s.bed()), fmt_hm(s.wake()));
        let bed_key = s.anchor == Anchor::Wake;
        if timeline {
            let ly = srect.bottom() - 36.0;
            let lx0 = srect.left() + 18.0;
            let lx1 = srect.right() - 18.0;
            let (bed_f, bed_c) = if bed_key { (key_f.clone(), pal.accent) } else { (other_f.clone(), pal.text) };
            let (wake_f, wake_c) = if bed_key { (other_f.clone(), pal.text) } else { (key_f.clone(), pal.accent) };
            let bw = p.layout_no_wrap(bed_s.clone(), bed_f.clone(), bed_c).size().x;
            let ww_ = p.layout_no_wrap(wake_s.clone(), wake_f.clone(), wake_c).size().x;
            p.text(Pos2::new(lx0, ly), Align2::LEFT_CENTER, &bed_s, bed_f, bed_c);
            p.text(Pos2::new(lx1, ly), Align2::RIGHT_CENTER, &wake_s, wake_f, wake_c);
            let a = Pos2::new(lx0 + bw + 12.0, ly);
            let b = Pos2::new(lx1 - ww_ - 12.0, ly);
            p.line_segment([a, b], egui::Stroke::new(1.5, pal.track));
            p.circle_filled(a, 3.0, if bed_key { pal.accent } else { pal.text2 });
            p.circle_filled(b, 3.0, if bed_key { pal.text2 } else { pal.accent });
            p.text(Pos2::new((a.x + b.x) * 0.5, ly - 12.0), Align2::CENTER_CENTER, hm_text(s.dur as i64), theme::regular(12.0), pal.text3);
            p.text(Pos2::new(lx0, ly + 23.0), Align2::LEFT_CENTER, t("入睡", "bed"), theme::regular(11.0), pal.text3);
            p.text(Pos2::new(lx1, ly + 23.0), Align2::RIGHT_CENTER, t("起床", "wake"), theme::regular(11.0), pal.text3);
        }

        // reminder
        let ry = srect.bottom() + 15.0 + gap_y * 1.25;
        let row = Rect::from_min_size(Pos2::new(body.left() + 22.0, ry - 15.0), Vec2::new(body.width() - 44.0, 30.0));
        // narrow window: shorter chip labels instead of chips running off the edge
        let full_w = 42.0 + 8.0 + 6.0 * LEADS.len() as f32 + LEADS.iter().map(|m| widgets::chip_width(ui, &lead_label(*m, false))).sum::<f32>();
        let short_labels = full_w > row.width();
        at(ui, row, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            widgets::toggle(ui, &pal, &mut s.enabled);
            ui.add_space(8.0);
            let dim = if s.enabled { 1.0 } else { 0.45 };
            ui.scope(|ui| {
                ui.set_opacity(dim);
                for m in LEADS {
                    if widgets::chip(ui, &pal, &lead_label(m, short_labels), s.lead == m && s.enabled).clicked() {
                        s.lead = m;
                        s.enabled = true;
                    }
                }
            });
        });

        // wheel over the page's blank parts flips 几点睡 / 几点起 (the wheels keep their own)
        let busy = [rh, rm, rdh, rdm];
        let over = ui.ctx().pointer_hover_pos().filter(|p| body.contains(*p) && !busy.iter().any(|r| r.contains(*p)));
        if over.is_some() {
            let now_t = ui.input(|i| i.time);
            let id = egui::Id::new("anchor-wheel");
            let (mut acc, last) = ui.ctx().data(|d| d.get_temp::<(f32, f64)>(id)).unwrap_or((0.0, -10.0));
            let mut dir = 0;
            ui.input(|i| {
                for e in &i.events {
                    if let egui::Event::MouseWheel { unit, delta, .. } = e {
                        match unit {
                            egui::MouseWheelUnit::Point => acc += delta.y,
                            _ => acc += delta.y.signum() * 40.0,
                        }
                    }
                }
            });
            if acc.abs() >= 40.0 {
                if now_t - last > 0.3 {
                    dir = if acc > 0.0 { -1 } else { 1 };
                }
                acc = 0.0;
            }
            let want = match (dir, s.anchor) {
                (-1, Anchor::Wake) => Some(Anchor::Bed),
                (1, Anchor::Bed) => Some(Anchor::Wake),
                _ => None,
            };
            let mut stamp = last;
            if let Some(a) = want {
                let (bed, wake) = (s.bed(), s.wake());
                s.anchor = a;
                s.time = if a == Anchor::Bed { bed } else { wake };
                stamp = now_t;
                ui.ctx().request_repaint();
            }
            ui.ctx().data_mut(|d| d.insert_temp(id, (acc, stamp)));
        }

        self.sleep = s;
        // the "until bed" line counts down
        ui.ctx().request_repaint_after(Duration::from_secs(5));
    }
}

/// How long the finish pulse runs before the clock settles on a still "done" look.
pub const PULSE_SECS: f64 = 10.0;

/// Seconds since the countdown was first seen finished (infinite while it is not).
pub fn done_age(ctx: &egui::Context, done: bool) -> f64 {
    let id = egui::Id::new("done-since");
    if !done {
        ctx.data_mut(|d| d.remove::<f64>(id));
        return f64::INFINITY;
    }
    let now = ctx.input(|i| i.time);
    let t0 = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(id, || now));
    now - t0
}

fn at<R>(ui: &mut Ui, rect: Rect, f: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::left_to_right(Align::Center)), f).inner
}

fn hm_text(mins: i64) -> String {
    i18n::hm(mins)
}
