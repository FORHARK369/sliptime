//! The window shell: winit for the window and input, egui for layout, our CPU rasterizer
//! for pixels, GDI to put them on screen. No GPU context is ever created.

use crate::menu::{self, Msg};
use crate::platform::{self, HT_CLIENT, HT_NOWHERE};
use crate::raster::Raster;
use crate::theme::{self, Pal};
use crate::timer::{self, SleepCfg};
use crate::ui::View;
use egui::{Context, ViewportCommand, ViewportId, ViewportInfo};
use serde::{Deserialize, Serialize};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

#[derive(Debug, Clone, Copy)]
pub enum Wake {
    Main(Duration),
    Popup(Duration),
    Drops(Duration),
}

#[derive(Serialize, Deserialize, Default, PartialEq, Clone)]
struct Saved {
    cd: Option<[usize; 3]>,
    sleep: Option<SleepCfg>,
    tab: Option<usize>,
    style: Option<usize>,
    pinned: Option<bool>,
    cycle: Option<timer::CycleCfg>,
    opacity: Option<f32>,
    big_opacity: Option<f32>,
    text_theme: Option<usize>,
    lang: Option<usize>,
    shadow: Option<bool>,
    unpass_done: Option<bool>,
    running: Option<(i64, u64, Option<u64>)>,
    /// focus cycle in progress with the saved countdown: (round, resting)
    phase: Option<(u32, bool)>,
    /// the saved countdown is a quick break
    brk: Option<bool>,
    /// physical x, y and logical w, h
    win: Option<(i32, i32, f32, f32)>,
    /// each mode's own last place and size (same units)
    big: Option<(i32, i32, f32, f32)>,
    mini: Option<(i32, i32, f32, f32)>,
    /// shadow margin the mini rect was saved with (older files: 5)
    mini_pad: Option<f32>,
    full: Option<(f32, f32)>,
    /// full window: how much of the Mica colour shows through (0..1)
    tint: Option<f32>,
}

fn state_path() -> Option<std::path::PathBuf> {
    platform::data_dir().map(|d| d.join("state.json"))
}

fn load() -> Saved {
    state_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// How long the UI must sit still (no input, no animation) before scratch memory is
/// handed back to the OS.
const IDLE_TRIM: Duration = Duration::from_millis(1500);

struct Surface {
    window: Arc<Window>,
    hwnd: isize,
    state: egui_winit::State,
    info: ViewportInfo,
    raster: Raster,
    damage: crate::damage::Damage,
    #[cfg(feature = "gpu")]
    gl: Option<crate::gpu::Gl>,
    next: Option<Instant>,
    last: Instant,
    /// shortest gap between two animation frames
    min_frame: Duration,
    /// last frame with input or a running animation
    active: Instant,
    idle_trimmed: bool,
    /// font atlas side; nudging it by a texel makes egui start a fresh atlas
    atlas_side: usize,
}

impl Surface {
    fn new(ctx: &Context, window: Window) -> Self {
        let window = Arc::new(window);
        let hwnd = platform::hwnd_of(&*window);
        // the font atlas is as wide as this; 2048 keeps it (and its copy here) small
        let state = egui_winit::State::new(ctx.clone(), ViewportId::ROOT, &*window, Some(window.scale_factor() as f32), window.theme(), Some(2048));
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, ctx, &window, true);
        let now = Instant::now();
        Self {
            window,
            hwnd,
            state,
            info,
            raster: Raster::default(),
            damage: Default::default(),
            #[cfg(feature = "gpu")]
            gl: None,
            next: None,
            last: now,
            min_frame: Duration::from_millis(16),
            active: now,
            idle_trimmed: true,
            atlas_side: 2048,
        }
    }

    /// Ask for a frame after `d`, never sooner than the frame-rate cap allows
    /// (there is no vsync pacing us).
    fn schedule(&mut self, d: Duration, focused: bool) {
        let min = if focused { self.min_frame } else { self.min_frame.max(Duration::from_millis(33)) };
        let at = if d.is_zero() { self.last + min } else { Instant::now() + d.max(min) };
        self.next = Some(self.next.map_or(at, |n| n.min(at)));
    }

    /// Next frame must repaint everything (resized, shown again, backend changed).
    fn invalidate(&mut self) {
        self.damage.invalidate();
    }

    /// Release what an idle window does not need: worker threads, spare capacity.
    fn trim(&mut self) {
        self.raster.release_workers();
        self.damage.shrink();
        self.idle_trimmed = true;
    }

    /// Run one egui pass, paint what changed and present. Returns the viewport commands.
    fn frame(&mut self, ctx: &Context, mut ui_fn: impl FnMut(&mut egui::Ui)) -> (Vec<ViewportCommand>, Duration) {
        self.last = Instant::now();
        self.next = None;
        egui_winit::update_viewport_info(&mut self.info, ctx, &self.window, false);
        let mut raw = self.state.take_egui_input(&self.window);
        raw.max_texture_side = Some(self.atlas_side);
        let had_input = !raw.events.is_empty();
        raw.viewports = std::iter::once((ViewportId::ROOT, self.info.clone())).collect();
        let mut out = ctx.run_ui(raw, |ui| ui_fn(ui));
        self.state.handle_platform_output(&self.window, std::mem::take(&mut out.platform_output));
        let (commands, delay) = match out.viewport_output.remove(&ViewportId::ROOT) {
            Some(vo) => (vo.commands, vo.repaint_delay),
            None => (Vec::new(), Duration::MAX),
        };
        if had_input || delay < Duration::from_millis(60) {
            self.active = self.last;
            self.idle_trimmed = false;
        }

        let size = self.window.inner_size();
        let (w, h) = (size.width as usize, size.height as usize);
        let ppp = out.pixels_per_point;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32) / ppp);
        if !out.textures_delta.is_empty() || w != self.raster.w || h != self.raster.h {
            self.damage.invalidate();
        }
        let shapes = std::mem::take(&mut out.shapes);
        let dirty = self.damage.diff(&shapes, screen);
        #[cfg(feature = "gpu")]
        if let Some(gl) = &mut self.gl {
            // the GPU redraws whole frames; it only skips the ones where nothing changed
            // (a texture update always counts as a change)
            if dirty.is_some() {
                let prims = ctx.tessellate(shapes, ppp);
                gl.paint(w as u32, h as u32, ppp, &prims, &out.textures_delta);
            }
            self.raster.w = w;
            self.raster.h = h;
            return (commands, delay);
        }
        self.raster.set_textures(&out.textures_delta);
        if let Some(d) = dirty {
            let shapes = crate::damage::touching(shapes, d);
            let prims = ctx.tessellate(shapes, ppp);
            self.raster.paint(w, h, ppp, &prims, Some(crate::damage::to_px(d, ppp, w, h)));
            platform::present(self.hwnd, self.raster.w, self.raster.h, &self.raster.buf);
        }
        self.raster.free_textures(&out.textures_delta);
        (commands, delay)
    }
}

struct Popup {
    s: Surface,
    ctx: Context,
    model: menu::Model,
    focused_once: bool,
    close: bool,
    opened: Instant,
}

pub struct App {
    ctx: Context,
    view: View,
    main: Option<Surface>,
    popup: Option<Popup>,
    /// the two droplets offered after a countdown ends
    drops: Option<crate::drops::Host>,
    proxy: Arc<Mutex<EventLoopProxy<Wake>>>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    visible: bool,
    title: String,
    dark_applied: Option<(bool, usize)>,
    compact_applied: Option<(bool, bool)>,
    /// each mode's last rect (physical x, y, logical w, h)
    big_rect: Option<(i32, i32, f32, f32)>,
    mini_rect: Option<(i32, i32, f32, f32)>,
    /// a mode switch is in flight (target: true = mini) until a frame shows that mode
    switching: Option<bool>,
    /// a transition happened: the next apply_window_state also re-anchors and re-checks placement
    transition: bool,
    system_zh: bool,
    /// last seen timer::Shared::ends, and until when click-through is suspended
    ends_seen: u64,
    pass_until: Option<Instant>,
    saved: Saved,
    save_at: Option<Instant>,
    trimmed: bool,
    show_handle: isize,
    next_poll: Option<Instant>,
    /// mini clock, auto text: luminance just outside it, and when to look again
    behind: Option<f32>,
    behind_next: Option<Instant>,
    tray: Option<tray_icon::TrayIcon>,
}

pub fn run(show_handle: isize, start_hidden: bool) {
    let Ok(event_loop) = EventLoop::<Wake>::with_user_event().build() else { return };
    let proxy = Arc::new(Mutex::new(event_loop.create_proxy()));

    let ctx = Context::default();
    ctx.set_fonts(theme::fonts());
    ctx.global_style_mut(|s| {
        s.interaction.selectable_labels = false;
        s.animation_time = 0.18;
    });
    // the content zoom follows the window size only
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    {
        let proxy = proxy.clone();
        ctx.set_request_repaint_callback(move |info| {
            let _ = proxy.lock().unwrap().send_event(Wake::Main(info.delay));
        });
    }

    let saved = load();
    platform::refresh_autostart();
    let system_zh = platform::system_zh();
    let lang = saved.lang.unwrap_or(0).min(2);
    crate::i18n::set_en(crate::i18n::resolve(lang, system_zh));
    let accent = platform::accent().unwrap_or([0, 120, 212]);
    let style = saved.style.unwrap_or(0).min(1);
    let sleep = saved.sleep.unwrap_or_default().sane();
    let cycle_cfg = saved.cycle.unwrap_or_default().sane();
    let h = timer::new(sleep);
    if let Some(r) = saved.running {
        let mut g = h.0.lock().unwrap();
        g.countdown = timer::from_saved(r);
        if !matches!(g.countdown, timer::Countdown::Idle) {
            g.cycle = saved.phase.map(|(round, rest)| timer::Cycle {
                cfg: cycle_cfg,
                round: round.max(1),
                phase: if rest { timer::Phase::Rest } else { timer::Phase::Focus },
            });
            g.brk = g.cycle.is_none() && saved.brk.unwrap_or(false);
        }
    }
    timer::spawn_waker(h.clone(), ctx.clone());

    let (tx, rx) = mpsc::channel::<Msg>();
    {
        let tx = tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            while platform::wait_show(show_handle) {
                let _ = tx.send(Msg::Show);
                ctx.request_repaint();
            }
        });
    }

    let full = saved.full.map(|(w, h)| egui::vec2(w, h)).unwrap_or(crate::chrome::FULL_SIZE);
    let view = View {
        zoom: 1.0,
        h,
        tab: saved.tab.unwrap_or(0).min(1),
        cd: saved.cd.map(|[h, m, s]| [h.min(23), m.min(59), s.min(59)]).unwrap_or([0, 25, 0]),
        sleep,
        pal: Pal::new(true, style == 1, accent),
        accent,
        translucent: false,
        style,
        pinned: saved.pinned.unwrap_or(false),
        full_size: full,
        cycle_cfg,
        focus_open: false,
        opacity: saved.opacity.unwrap_or(0.85).clamp(crate::chrome::MINI_MIN_OPACITY, 1.0),
        big_opacity: saved.big_opacity.unwrap_or(1.0).clamp(crate::chrome::BIG_MIN_OPACITY, 1.0),
        text_theme: saved.text_theme.unwrap_or(0).min(2),
        lang,
        shadow: saved.shadow.unwrap_or(true),
        tint: saved.tint.unwrap_or(crate::chrome::DEFAULT_TINT).clamp(0.0, 1.0),
        unpass_done: saved.unpass_done.unwrap_or(true),
        pass_paused: false,
        switch_to: None,
        opacity_shown: -10.0,
        passthrough: false,
        context_menu: false,
        compact: false,
        edge_hot: false,
        ghost: false,
        typed: String::new(),
        typed_at: -10.0,
    };

    // each mode's own rect; an older state file only has the one it was closed in
    let mini_win = saved.win.filter(|w| w.3 < 560.0 || w.2 < 330.0);
    let big_rect = saved.big.or(if mini_win.is_none() { saved.win } else { None });
    let mut mini_rect = saved.mini.or(mini_win);
    // a rect saved around an older, narrower shadow margin: keep the clock's own size
    if saved.shadow.unwrap_or(true) {
        let d = crate::chrome::SHADOW_PAD - saved.mini_pad.unwrap_or(5.0);
        if let Some((x, y, w, h)) = mini_rect.as_mut() {
            if d != 0.0 {
                *x -= d.round() as i32;
                *y -= d.round() as i32;
                *w += 2.0 * d;
                *h += 2.0 * d;
            }
        }
    }
    let mut app = App {
        ctx,
        view,
        main: None,
        popup: None,
        drops: None,
        proxy,
        tx,
        rx,
        visible: !start_hidden,
        title: String::new(),
        dark_applied: None,
        compact_applied: None,
        big_rect,
        mini_rect,
        switching: None,
        transition: true,
        system_zh,
        ends_seen: 0,
        pass_until: None,
        saved,
        save_at: None,
        trimmed: false,
        show_handle,
        next_poll: None,
        behind: None,
        behind_next: None,
        tray: None,
    };
    let _ = event_loop.run_app(&mut app);
}

impl App {
    fn snapshot(&self) -> Saved {
        let mut s = self.saved.clone();
        let v = &self.view;
        s.cd = Some(v.cd);
        s.sleep = Some(v.sleep);
        s.tab = Some(v.tab);
        s.style = Some(v.style);
        s.pinned = Some(v.pinned);
        s.cycle = Some(v.cycle_cfg);
        s.opacity = Some((v.opacity * 100.0).round() / 100.0);
        s.big_opacity = Some((v.big_opacity * 100.0).round() / 100.0);
        s.text_theme = Some(v.text_theme);
        s.lang = Some(v.lang);
        s.shadow = Some(v.shadow);
        s.unpass_done = Some(v.unpass_done);
        s.running = timer::to_saved(v.countdown());
        if s.running.is_some() {
            let g = v.h.0.lock().unwrap();
            s.phase = g.cycle.map(|c| (c.round, c.phase == timer::Phase::Rest));
            s.brk = g.brk.then_some(true);
        }
        s.full = Some((v.full_size.x, v.full_size.y));
        s.big = self.big_rect;
        s.mini = self.mini_rect;
        s.mini_pad = Some(crate::chrome::SHADOW_PAD);
        s.tint = Some((v.tint * 100.0).round() / 100.0);
        if let Some(m) = &self.main {
            if let Ok(p) = m.window.outer_position() {
                let sz = m.window.inner_size().to_logical::<f32>(m.window.scale_factor());
                s.win = Some((p.x, p.y, sz.width, sz.height));
            }
        }
        s
    }

    fn save_now(&mut self) {
        let s = self.snapshot();
        if s == self.saved {
            return;
        }
        // write a temp file and rename it over the old one: a crash mid-write never
        // leaves a truncated state.json behind
        if let (Some(p), Ok(json)) = (state_path(), serde_json::to_string(&s)) {
            if let Some(d) = p.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
        self.saved = s;
    }

    fn wake(&self) {
        let _ = self.proxy.lock().unwrap().send_event(Wake::Main(Duration::ZERO));
    }

    fn show(&mut self) {
        self.visible = true;
        self.transition = true;
        self.trimmed = false;
        if let Some(m) = &mut self.main {
            m.invalidate();
            m.window.set_visible(true);
            m.window.set_minimized(false);
            m.window.focus_window();
        }
        // first frame right away, so the window never shows an empty backdrop
        self.paint_main();
    }

    fn hide(&mut self) {
        self.visible = false;
        self.transition = true;
        // droplets that were budding off the clock move to the toast corner
        self.drops_anchor_moved();
        if let Some(m) = &mut self.main {
            m.window.set_visible(false);
            m.raster.release();
            m.invalidate();
        }
        self.save_now();
    }

    fn set_passthrough(&mut self, on: bool) {
        self.view.passthrough = on;
        self.transition = true;
        self.view.edge_hot = false;
        self.view.ghost = false;
        self.apply_window_state();
        if let Some(m) = &self.main {
            m.window.request_redraw();
        }
        self.next_poll = if on { Some(Instant::now()) } else { None };
    }

    /// Bring the OS window in line with the view, in one place. Runs every frame, on every
    /// click-through poll and right after every transition (show, mode switch, click-through,
    /// pin, style/theme/shadow/opacity change). Every step is idempotent: the cheap ones
    /// are re-checked each time (other code, winit included, may rewrite window styles),
    /// the costly ones (backdrop, frame) only run when their inputs change.
    fn apply_window_state(&mut self) {
        let transition = std::mem::take(&mut self.transition);
        let dark = self.want_dark();
        if self.dark_applied != Some((dark, self.view.style)) {
            let v = &mut self.view;
            v.accent = platform::accent().unwrap_or(v.accent);
            v.pal = Pal::new(dark, v.style == 1, v.accent);
            self.dark_applied = Some((dark, v.style));
            self.compact_applied = None;
        }
        // menu open across a change: it shows the current state
        if let Some(p) = &mut self.popup {
            let v = &self.view;
            p.model.compact = v.compact;
            p.model.visible = self.visible;
            p.model.pinned = v.pinned;
            p.model.passthrough = v.passthrough;
            p.model.shadow = v.shadow;
            p.model.style = v.style;
            p.model.text_theme = v.text_theme;
            p.model.lang = v.lang;
        }
        platform::set_wide_band(self.view.passthrough);
        let Some(m) = self.main.as_mut() else { return };
        if !self.visible {
            self.next_poll = None;
            return;
        }
        platform::set_frame(m.hwnd, self.view.compact);
        let inset = if self.view.compact && self.view.shadow { (crate::chrome::SHADOW_PAD as f64 * m.window.scale_factor()).round() as i32 } else { 0 };
        platform::set_hit_inset(inset);
        let mut moved_mode = false;
        // the mini view paints its own (adjustable) background and its own light shadow,
        // so the OS backdrop and system shadow step aside
        if self.compact_applied != Some((self.view.compact, self.view.shadow)) {
            let v = &mut self.view;
            let kind = if v.compact { 1 } else if v.style == 1 { 3 } else { 2 };
            v.translucent = platform::apply_backdrop(m.hwnd, dark, kind);
            self.compact_applied = Some((v.compact, v.shadow));
            m.invalidate();
            m.window.request_redraw();
            moved_mode = true;
        }
        // the mini clock animates at a lower rate than the full window
        m.min_frame = Duration::from_millis(if self.view.compact { 25 } else { 16 });
        if platform::is_topmost(m.hwnd) != self.view.pinned {
            m.window.set_window_level(if self.view.pinned { winit::window::WindowLevel::AlwaysOnTop } else { winit::window::WindowLevel::Normal });
        }
        // click-through: the edge band is polled in both modes, and only while it is on
        if self.view.passthrough {
            if self.next_poll.is_none() {
                self.next_poll = Some(Instant::now());
            }
        } else {
            self.next_poll = None;
            self.view.edge_hot = false;
            self.view.ghost = false;
        }
        let v = &self.view;
        let through = v.passthrough && !v.edge_hot && self.pass_until.is_none();
        let alpha = if v.compact { 255 } else { (v.big_opacity.clamp(crate::chrome::BIG_MIN_OPACITY, 1.0) * 255.0).round() as u8 };
        platform::set_layer(m.hwnd, through, alpha);
        if transition || moved_mode {
            platform::ensure_onscreen(m.hwnd);
            self.drops_anchor_moved();
        }
    }

    /// A countdown or phase just ended: in click-through mode, let clicks land on the window
    /// (the finish buttons) for as long as they are shown, or until the user clicks once.
    fn check_ends(&mut self) {
        let ends = self.view.h.0.lock().unwrap().ends;
        if ends == self.ends_seen {
            return;
        }
        self.ends_seen = ends;
        self.open_drops();
        if self.view.passthrough && self.view.unpass_done && self.visible {
            self.pass_until = Some(Instant::now() + Duration::from_secs(10));
            self.view.pass_paused = true;
            self.view.ghost = false;
            self.apply_window_state();
            if let Some(m) = &self.main {
                m.window.request_redraw();
            }
        }
    }

    /// A countdown just finished: bud the two quick actions off the mini clock, or off the
    /// toast corner when no window is shown. The full window has its own buttons.
    fn open_drops(&mut self) {
        if !matches!(self.view.countdown(), timer::Countdown::Done { .. }) {
            return;
        }
        let Some(m) = &self.main else { return };
        if self.visible && !self.view.compact {
            return;
        }
        let scale = m.window.scale_factor() as f32;
        let (anchor, above) = self.drops_anchor();
        let proxy = self.proxy.clone();
        self.drops = crate::drops::Host::open(anchor, scale, above, self.view.opacity, move |d| {
            let _ = proxy.lock().unwrap().send_event(Wake::Drops(d));
        });
    }

    /// Where the droplets bud from: the mini clock while it is shown, otherwise the corner
    /// where the toast appears.
    fn drops_anchor(&self) -> ((i32, i32, i32, i32), bool) {
        if self.visible && self.view.compact {
            return (self.mini_body(), false);
        }
        let scale = self.main.as_ref().map_or(1.0, |m| m.window.scale_factor() as f32);
        let (_, _, wr, wb) = platform::work_area_at(0, 0);
        let s = |v: f32| (v * scale) as i32;
        ((wr - s(316.0) - s(14.0), wb - s(68.0) - s(14.0), wr - s(14.0), wb - s(14.0)), true)
    }

    fn drops_anchor_moved(&mut self) {
        if self.drops.is_none() {
            return;
        }
        let (anchor, above) = self.drops_anchor();
        let scale = self.main.as_ref().map_or(1.0, |m| m.window.scale_factor() as f32);
        if let Some(d) = &mut self.drops {
            d.moved(anchor, above, scale);
        }
    }

    /// Screen rect of the mini clock itself (inside its shadow margin).
    fn mini_body(&self) -> (i32, i32, i32, i32) {
        let Some(m) = &self.main else { return (0, 0, 0, 0) };
        let (l, t, r, b) = platform::window_rect(m.hwnd);
        let pad = if self.view.shadow { (crate::chrome::SHADOW_PAD as f64 * m.window.scale_factor()).round() as i32 } else { 0 };
        (l + pad, t + pad, r - pad, b - pad)
    }

    fn paint_drops(&mut self) {
        let pal = self.view.pal;
        let Some(d) = &mut self.drops else { return };
        let (act, gone) = d.frame(&pal);
        match act {
            Some(crate::drops::Act::Again) => {
                if let timer::Countdown::Done { total } = self.view.countdown() {
                    self.view.start(timer::Countdown::Running { end: Instant::now() + total, total }, None);
                }
            }
            Some(crate::drops::Act::Focus) => self.view.start_cycle(),
            None => {}
        }
        if act.is_some() {
            self.resume_passthrough();
            if let Some(m) = &self.main {
                m.window.request_redraw();
            }
        }
        if gone {
            self.drops = None;
        }
    }

    fn resume_passthrough(&mut self) {
        if self.pass_until.take().is_some() {
            self.view.pass_paused = false;
            self.apply_window_state();
            if let Some(m) = &self.main {
                m.window.request_redraw();
            }
        }
    }

    /// The text theme decides light/dark: auto follows the system.
    fn want_dark(&self) -> bool {
        match self.view.text_theme {
            1 => false,
            2 => true,
            _ => {
                let system = self.ctx.theme() == egui::Theme::Dark;
                // a translucent mini clock reads against what is behind it, not the system theme
                match self.behind {
                    Some(l) if self.view.compact => {
                        let cur = self.dark_applied.map_or(system, |d| d.0);
                        theme::mini_auto_dark(system, cur, self.view.style == 1, self.view.opacity, l)
                    }
                    _ => system,
                }
            }
        }
    }

    /// Auto text on the mini clock: look at the backdrop every couple of seconds (not while a
    /// button is held, so a drag across a busy desktop does not flip it on the way).
    fn sample_behind(&mut self, now: Instant) -> Option<Instant> {
        let on = self.visible && self.view.compact && self.view.text_theme == 0;
        if !on {
            self.behind = None;
            self.behind_next = None;
            return None;
        }
        let Some(m) = &self.main else { return None };
        if self.behind_next.is_none_or(|t| t <= now) {
            self.behind_next = Some(now + Duration::from_secs(2));
            if !platform::mouse_down() {
                let before = self.want_dark();
                self.behind = platform::backdrop_luma(m.hwnd);
                if self.want_dark() != before {
                    m.window.request_redraw();
                }
            }
        }
        self.behind_next
    }

    fn apply(&mut self, el: &ActiveEventLoop, m: Msg) {
        match m {
            Msg::Show => self.show(),
            Msg::Hide => self.hide(),
            Msg::Toggle => {
                if self.visible {
                    self.hide()
                } else {
                    self.show()
                }
            }
            Msg::Quit => {
                self.save_now();
                el.exit();
            }
            Msg::Style(k) => {
                self.view.style = k;
                self.dark_applied = None;
                self.compact_applied = None;
            }
            Msg::Passthrough => {
                let on = !self.view.passthrough;
                self.set_passthrough(on);
            }
            Msg::Pin => {
                let on = !self.view.pinned;
                self.view.pinned = on;
                if let Some(m) = &self.main {
                    m.window.set_window_level(if on { winit::window::WindowLevel::AlwaysOnTop } else { winit::window::WindowLevel::Normal });
                }
            }
            Msg::Opacity(v) => {
                self.view.opacity = v.clamp(crate::chrome::MINI_MIN_OPACITY, 1.0);
                self.view.opacity_shown = -10.0;
            }
            Msg::BigOpacity(v) => {
                self.view.big_opacity = v.clamp(crate::chrome::BIG_MIN_OPACITY, 1.0);
                self.apply_window_state();
            }
            Msg::TextTheme(k) => {
                self.view.text_theme = k;
                self.dark_applied = None;
                self.compact_applied = None;
            }
            Msg::Lang(k) => {
                self.view.lang = k;
                crate::i18n::set_en(crate::i18n::resolve(k, self.system_zh));
            }
            Msg::Tint(v) => {
                self.view.tint = v.clamp(0.0, 1.0);
                if let Some(m) = &mut self.main {
                    m.window.request_redraw();
                }
            }
            Msg::UnpassDone => {
                self.view.unpass_done = !self.view.unpass_done;
                if !self.view.unpass_done {
                    self.resume_passthrough();
                }
            }
            Msg::Shadow => {
                self.view.shadow = !self.view.shadow;
                let d = if self.view.shadow { crate::chrome::SHADOW_PAD } else { -crate::chrome::SHADOW_PAD };
                self.grow_mini(d);
                self.compact_applied = None;
            }
            Msg::StartCountdown => {
                let mut total = self.view.cd_total();
                if total.is_zero() {
                    total = Duration::from_secs(25 * 60);
                }
                self.view.start(timer::Countdown::Running { end: Instant::now() + total, total }, None);
            }
            Msg::StartFocus => self.view.start_cycle(),
            Msg::StartBreak => self.view.start_break(Duration::from_secs(crate::chrome::BREAK_MIN as u64 * 60)),
            Msg::Mini => {
                if !self.visible {
                    self.show();
                }
                let compact = self.view.compact;
                self.view.toggle_mini(&self.ctx, compact);
            }
            Msg::Autostart => platform::set_autostart(!platform::autostart_enabled()),
            Msg::Menu(x, y) => {
                if self.popup.is_some() {
                    self.popup = None;
                } else {
                    self.open_menu(el, x, y);
                }
            }
        }
        // every menu/tray action is a transition: re-apply the whole window state now
        // (also when hidden, where nothing will paint)
        self.transition = true;
        self.apply_window_state();
        if let Some(m) = &self.main {
            m.window.request_redraw();
        }
        self.save_at.get_or_insert(Instant::now() + Duration::from_secs(1));
    }

    fn open_menu(&mut self, el: &ActiveEventLoop, x: i32, y: i32) {
        use winit::platform::windows::WindowAttributesExtWindows;
        let model = menu::Model {
            compact: self.view.compact,
            visible: self.visible,
            pinned: self.view.pinned,
            passthrough: self.view.passthrough,
            autostart: platform::autostart_enabled(),
            style: self.view.style,
            opacity: self.view.opacity,
            big_opacity: self.view.big_opacity,
            text_theme: self.view.text_theme,
            lang: self.view.lang,
            shadow: self.view.shadow,
            tint: self.view.tint,
            unpass_done: self.view.unpass_done,
            cd_secs: { let t = self.view.cd_total().as_secs(); if t == 0 { 25 * 60 } else { t } },
            focus_min: self.view.cycle_cfg.focus,
            break_min: crate::chrome::BREAK_MIN,
            page: 0,
        };
        let scale = el
            .available_monitors()
            .find(|m| {
                let (p, s) = (m.position(), m.size());
                x >= p.x && y >= p.y && x < p.x + s.width as i32 && y < p.y + s.height as i32
            })
            .map(|m| m.scale_factor())
            .unwrap_or(1.0);
        let (lw, lh) = (menu::WIDTH, menu::height(&model));
        let (pw, ph) = ((lw as f64 * scale) as i32, (lh as f64 * scale) as i32);
        let (l, t, r, b) = platform::work_area_at(x, y);
        let px = if x + pw > r { (x - pw).max(l) } else { x };
        let py = if y + ph > b { (y - ph).max(t) } else { y };
        let attrs = Window::default_attributes()
            .with_title("SlipTime")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_visible(false)
            .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
            .with_inner_size(LogicalSize::new(lw, lh))
            .with_position(PhysicalPosition::new(px, py))
            .with_skip_taskbar(true);
        let Ok(window) = el.create_window(attrs) else { return };
        let ctx = Context::default();
        ctx.set_fonts(theme::fonts());
        ctx.global_style_mut(|s| {
            s.interaction.selectable_labels = false;
            s.animation_time = 0.15;
        });
        ctx.set_theme(if self.view.pal.dark { egui::Theme::Dark } else { egui::Theme::Light });
        {
            let proxy = self.proxy.clone();
            ctx.set_request_repaint_callback(move |info| {
                let _ = proxy.lock().unwrap().send_event(Wake::Popup(info.delay));
            });
        }
        let s = Surface::new(&ctx, window);
        platform::install_frame(s.hwnd, false);
        platform::apply_backdrop(s.hwnd, self.view.pal.dark, 3);
        s.window.set_visible(true);
        s.window.focus_window();
        platform::force_foreground(s.hwnd);
        self.popup = Some(Popup { s, ctx, model, focused_once: false, close: false, opened: Instant::now() });
        // paint in the same turn as showing: no empty first frame
        self.paint_popup(el);
    }

    fn paint_main(&mut self) {
        let dark = self.want_dark();
        let Some(m) = self.main.as_mut() else { return };
        if !self.visible {
            return;
        }
        let _ = (m, dark);
        self.apply_window_state();
        let Some(m) = self.main.as_mut() else { return };
        // page zoom follows the window size in steps; while a resize drag grows the window it
        // waits for the release, so a live drag never rasterises text at every step on the way
        let logical = m.window.inner_size().to_logical::<f32>(m.window.scale_factor());
        let want = crate::chrome::content_zoom(egui::vec2(logical.width, logical.height));
        let z = self.view.zoom;
        let mut held = false;
        if want != z {
            if want > z && platform::mouse_down() {
                held = true;
            } else {
                self.view.zoom = want;
                self.ctx.set_zoom_factor(want);
                // text at the old zoom is never drawn again: drop its glyphs with the atlas
                m.atlas_side = if m.atlas_side == 2048 { 2047 } else { 2048 };
            }
        }
        let view = &mut self.view;
        let mut title = String::new();
        let (cmds, delay) = m.frame(&self.ctx, |ui| title = view.draw(ui));
        // settings only change through input: save a moment after it, not on every frame
        if m.active == m.last {
            self.save_at.get_or_insert(Instant::now() + Duration::from_secs(2));
        }
        let focused = m.window.has_focus();
        if delay != Duration::MAX {
            m.schedule(delay, focused);
        }
        if held {
            m.schedule(Duration::from_millis(120), focused);
        }
        if !self.view.compact {
            let s = m.window.inner_size().to_logical::<f32>(m.window.scale_factor());
            if s.width >= 330.0 && s.height >= 560.0 {
                self.view.full_size = egui::vec2(s.width, s.height);
            }
        }
        if title != self.title {
            m.window.set_title(&title);
            self.title = title;
        }
        let mut rest = Vec::new();
        let mut close = false;
        for c in cmds {
            match c {
                ViewportCommand::Close => close = true,
                ViewportCommand::CancelClose => {}
                ViewportCommand::MousePassthrough(on) => {
                    if on != self.view.passthrough {
                        let _ = self.tx.send(Msg::Passthrough);
                    }
                }
                other => rest.push(other),
            }
        }
        let mut actions = Vec::new();
        egui_winit::process_viewport_commands(&self.ctx, &mut m.info, rest, &m.window, &mut actions);
        if self.switching == Some(self.view.compact) {
            self.switching = None;
        }
        if let Some(to_mini) = self.view.switch_to.take() {
            self.switch_mode(to_mini);
        }
        self.apply_window_state();
        if std::mem::take(&mut self.view.context_menu) {
            let (x, y) = platform::cursor_pos();
            let _ = self.tx.send(Msg::Menu(x, y));
        }
        if close {
            let _ = self.tx.send(Msg::Hide);
        }
    }

    fn paint_popup(&mut self, el: &ActiveEventLoop) {
        let Some(p) = self.popup.as_mut() else { return };
        let pal = self.view.pal;
        let model = &mut p.model;
        let mut msgs = Vec::new();
        let mut close = false;
        let (_, delay) = p.s.frame(&p.ctx, |ui| {
            let (m, c) = menu::draw(ui, &pal, model);
            msgs = m;
            close = c;
        });
        if delay != Duration::MAX {
            p.s.schedule(delay, true);
        }
        if close {
            p.close = true;
        }
        // the page changed: fit the popup to it, still inside the work area
        let want = menu::height(model);
        let sz = p.s.window.inner_size().to_logical::<f32>(p.s.window.scale_factor());
        if (sz.height - want).abs() > 0.5 && !p.close {
            let sf = p.s.window.scale_factor();
            let _ = p.s.window.request_inner_size(LogicalSize::new(menu::WIDTH, want));
            if let Ok(pos) = p.s.window.outer_position() {
                let (_, t, _, b) = platform::work_area_at(pos.x, pos.y);
                let ph = (want as f64 * sf) as i32;
                let y = pos.y.min(b - ph).max(t);
                if y != pos.y {
                    p.s.window.set_outer_position(PhysicalPosition::new(pos.x, y));
                }
            }
            p.s.window.request_redraw();
        }
        for m in msgs {
            self.apply(el, m);
        }
        if self.popup.as_ref().is_some_and(|p| p.close) {
            self.popup = None;
        }
    }

    /// The window's current rect (physical x, y, logical w, h).
    fn current_rect(&self) -> Option<(i32, i32, f32, f32)> {
        let m = self.main.as_ref()?;
        let p = m.window.outer_position().ok()?;
        let sz = m.window.inner_size().to_logical::<f32>(m.window.scale_factor());
        (sz.width > 0.0 && sz.height > 0.0).then_some((p.x, p.y, sz.width, sz.height))
    }

    /// The shadow margin came or went: grow or shrink the mini clock's window by `d` logical
    /// px on every side, so the clock itself stays where it is and keeps its size.
    fn grow_mini(&mut self, d: f32) {
        let sf = self.main.as_ref().map_or(1.0, |m| m.window.scale_factor());
        let dp = (d as f64 * sf).round() as i32;
        if self.visible && self.view.compact {
            if let Some((x, y, w, h)) = self.current_rect() {
                let Some(m) = &self.main else { return };
                let _ = m.window.request_inner_size(LogicalSize::new(w + 2.0 * d, h + 2.0 * d));
                m.window.set_outer_position(PhysicalPosition::new(x - dp, y - dp));
                self.mini_rect = Some((x - dp, y - dp, w + 2.0 * d, h + 2.0 * d));
                self.transition = true;
            }
        } else if let Some((x, y, w, h)) = self.mini_rect {
            self.mini_rect = Some((x - dp, y - dp, w + 2.0 * d, h + 2.0 * d));
        }
    }

    /// Moved or resized: remember it for the mode it belongs to (only that one).
    fn record_rect(&mut self) {
        if !self.visible {
            return;
        }
        let Some(r) = self.current_rect() else { return };
        let mini = self.switching.unwrap_or(self.view.compact);
        if mini {
            self.mini_rect = Some(r);
        } else {
            self.big_rect = Some(r);
        }
    }

    /// Switch between the full window and the mini clock, each at its own last place and
    /// size, kept inside the work area of the monitor it lands on.
    fn switch_mode(&mut self, to_mini: bool) {
        if !self.visible {
            self.show();
        }
        self.record_rect();
        let Some(m) = &self.main else { return };
        let sf = m.window.scale_factor();
        let (l, t, r, _) = platform::window_rect(m.hwnd);
        let px = |v: f32| (v as f64 * sf).round() as i32;
        let (x, y, w, h) = if to_mini {
            self.mini_rect.unwrap_or_else(|| {
                // first time: by the top-right corner of the full window
                let s = crate::chrome::MINI_SIZE;
                (r - px(s.x) - px(16.0), t + px(16.0), s.x, s.y)
            })
        } else {
            self.big_rect.unwrap_or_else(|| {
                let s = self.view.full_size;
                (l, t, s.x, s.y)
            })
        };
        let (pw, ph) = (px(w), px(h));
        let (wl, wt, wr, wb) = platform::work_area_at(x + pw / 2, y + ph / 2);
        let x = x.min(wr - pw).max(wl);
        let y = y.min(wb - ph).max(wt);
        self.switching = Some(to_mini);
        let _ = m.window.request_inner_size(LogicalSize::new(w, h));
        m.window.set_outer_position(PhysicalPosition::new(x, y));
        // the new mode re-applies its backdrop, click-through flags and edge band
        self.compact_applied = None;
        self.transition = true;
        self.next_poll = None;
        self.view.edge_hot = false;
        self.view.ghost = false;
        if let Some(m) = &mut self.main {
            m.invalidate();
            m.window.request_redraw();
        }
    }

    /// While clicks pass through, a thin band along the edge still catches the mouse,
    /// so the menu stays reachable with a right-click.
    fn poll_passthrough(&mut self) {
        let Some(m) = &self.main else { return };
        if !self.view.passthrough || !self.visible {
            self.next_poll = None;
            return;
        }
        let (x, y) = platform::cursor_pos();
        let (l, t, r, b) = platform::window_rect(m.hwnd);
        // poll briskly only while the cursor is near the clock
        let near = (48.0 * m.window.scale_factor()) as i32;
        let close = x >= l - near && x < r + near && y >= t - near && y < b + near;
        self.next_poll = Some(Instant::now() + Duration::from_millis(if close { 50 } else { 400 }));
        let ht = platform::edge_hit(m.hwnd, x, y);
        let inside = ht != HT_NOWHERE;
        let hot = inside && ht != HT_CLIENT;
        let ghost = inside && !hot && self.pass_until.is_none();
        if hot != self.view.edge_hot || ghost != self.view.ghost {
            self.view.edge_hot = hot;
            self.view.ghost = ghost;
            m.window.request_redraw();
        }
        // re-check the style every tick: a mode switch or winit may have rewritten it
        self.apply_window_state();
    }
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.main.is_some() {
            return;
        }
        let accent = platform::accent().unwrap_or([0, 120, 212]);
        let (rgba, w, h) = crate::icon::moon(64, accent);
        let mut vb = egui::ViewportBuilder::default()
            .with_title("SlipTime")
            .with_app_id("sliptime")
            .with_inner_size(self.saved.win.map(|w| egui::vec2(w.2, w.3)).unwrap_or(self.view.full_size))
            .with_min_inner_size([96.0, 36.0])
            .with_resizable(true)
            .with_decorations(false)
            .with_maximize_button(false)
            .with_transparent(true)
            .with_visible(false)
            .with_icon(egui::IconData { rgba, width: w, height: h });
        if self.view.pinned {
            vb = vb.with_window_level(egui::WindowLevel::AlwaysOnTop);
        }
        #[cfg(feature = "gpu")]
        let (window, gl) = {
            let attrs = egui_winit::create_winit_window_attributes(&self.ctx, vb.clone());
            match crate::gpu::create(el, attrs) {
                Some((w, gl)) => {
                    egui_winit::apply_viewport_builder_to_window(&self.ctx, &w, &vb);
                    (w, Some(gl))
                }
                // no usable OpenGL: fall back to the CPU path
                None => match egui_winit::create_window(&self.ctx, el, &vb) {
                    Ok(w) => (w, None),
                    Err(_) => {
                        el.exit();
                        return;
                    }
                },
            }
        };
        #[cfg(not(feature = "gpu"))]
        let Ok(window) = egui_winit::create_window(&self.ctx, el, &vb) else {
            el.exit();
            return;
        };
        // restore the last position when it is still on a screen
        if let Some((x, y, ..)) = self.saved.win {
            let on_screen = el.available_monitors().any(|m| {
                let (p, s) = (m.position(), m.size());
                x + 40 >= p.x && y + 20 >= p.y && x + 40 < p.x + s.width as i32 && y + 20 < p.y + s.height as i32
            });
            if on_screen {
                window.set_outer_position(PhysicalPosition::new(x, y));
            }
        }
        #[allow(unused_mut)]
        let mut s = Surface::new(&self.ctx, window);
        #[cfg(feature = "gpu")]
        {
            s.gl = gl;
        }
        {
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            platform::install_hit_test(s.hwnd, move |x, y| {
                let _ = tx.send(Msg::Menu(x, y));
                ctx.request_repaint();
            });
        }
        self.view.h.0.lock().unwrap().hwnd = s.hwnd;
        let show = self.visible;
        if show {
            s.window.set_visible(true);
        }
        self.main = Some(s);
        if show {
            self.paint_main();
        }
        self.tray = build_tray(&self.ctx, self.tx.clone(), accent);
        let _ = self.show_handle;
    }

    fn user_event(&mut self, el: &ActiveEventLoop, e: Wake) {
        match e {
            Wake::Main(d) => {
                if let Some(m) = &mut self.main {
                    let f = m.window.has_focus();
                    m.schedule(d, f);
                }
            }
            Wake::Popup(d) => {
                if let Some(p) = &mut self.popup {
                    p.s.schedule(d, true);
                }
            }
            Wake::Drops(d) => {
                if let Some(h) = &mut self.drops {
                    h.schedule(d);
                }
            }
        }
        while let Ok(m) = self.rx.try_recv() {
            self.apply(el, m);
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let is_main = self.main.as_ref().is_some_and(|m| m.window.id() == id);
        let is_popup = self.popup.as_ref().is_some_and(|p| p.s.window.id() == id);
        if is_main {
            let m = self.main.as_mut().unwrap();
            let resp = m.state.on_window_event(&m.window, &event);
            match event {
                WindowEvent::CloseRequested => {
                    let _ = self.tx.send(Msg::Hide);
                    self.wake();
                }
                WindowEvent::RedrawRequested => self.paint_main(),
                // one click (finish button or anywhere) and click-through comes back
                WindowEvent::MouseInput { state: winit::event::ElementState::Released, .. } if self.pass_until.is_some() => {
                    m.window.request_redraw();
                    self.resume_passthrough();
                }
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Occluded(false) => {
                    m.invalidate();
                    if !matches!(event, WindowEvent::Resized(_)) {
                        // new monitor / DPI or back from being covered: re-check everything
                        self.transition = true;
                    }
                    let resized = matches!(event, WindowEvent::Resized(_));
                    m.window.request_redraw();
                    self.save_at.get_or_insert(Instant::now() + Duration::from_secs(2));
                    self.drops_anchor_moved();
                    if resized {
                        self.record_rect();
                    }
                }
                WindowEvent::Moved(_) => {
                    self.drops_anchor_moved();
                    self.record_rect();
                    self.save_at.get_or_insert(Instant::now() + Duration::from_secs(2));
                }
                // input goes through the frame cap (a fast mouse would otherwise drive a frame
                // per event); a frame where nothing visible changed is skipped after the egui pass
                _ => {
                    if resp.repaint {
                        if m.last.elapsed() >= m.min_frame {
                            m.window.request_redraw();
                        } else {
                            let f = m.window.has_focus();
                            m.schedule(Duration::ZERO, f);
                        }
                    }
                }
            }
        } else if is_popup {
            let p = self.popup.as_mut().unwrap();
            let resp = p.s.state.on_window_event(&p.s.window, &event);
            match event {
                WindowEvent::RedrawRequested => self.paint_popup(el),
                WindowEvent::Focused(true) => p.focused_once = true,
                WindowEvent::Focused(false) if p.focused_once => self.popup = None,
                WindowEvent::CloseRequested => self.popup = None,
                _ => {
                    if resp.repaint {
                        if p.s.last.elapsed() >= p.s.min_frame {
                            p.s.window.request_redraw();
                        } else {
                            p.s.schedule(Duration::ZERO, true);
                        }
                    }
                }
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        while let Ok(m) = self.rx.try_recv() {
            self.apply(el, m);
        }
        self.check_ends();
        let now = Instant::now();
        if self.pass_until.is_some_and(|t| t <= now) {
            self.resume_passthrough();
        }
        if self.next_poll.is_some_and(|t| t <= now) {
            self.poll_passthrough();
        }
        let mut wait: Option<Instant> = match (self.next_poll, self.pass_until) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let behind = self.sample_behind(now);
        let mut min = |t: Instant| wait = Some(wait.map_or(t, |w| w.min(t)));
        if let Some(t) = behind {
            min(t);
        }
        if let Some(m) = &mut self.main {
            if let Some(t) = m.next {
                if t <= now && self.visible {
                    m.next = None;
                    m.window.request_redraw();
                } else if self.visible {
                    min(t);
                }
            }
        }
        // a menu that never got focus (the foreground lock refused it) still closes on the
        // first click elsewhere
        if let Some(p) = &self.popup {
            if !p.focused_once && now.duration_since(p.opened) > Duration::from_millis(300) {
                let (x, y) = platform::cursor_pos();
                if platform::mouse_down() && platform::edge_hit(p.s.hwnd, x, y) == HT_NOWHERE {
                    self.popup = None;
                } else {
                    min(now + Duration::from_millis(50));
                }
            }
        }
        if let Some(p) = &mut self.popup {
            if let Some(t) = p.s.next {
                if t <= now {
                    p.s.next = None;
                    p.s.window.request_redraw();
                } else {
                    min(t);
                }
            }
        }
        // the droplets leave once the timer is no longer finished (restarted from the clock,
        // switched to the full window...)
        let keep = matches!(self.view.countdown(), timer::Countdown::Done { .. }) && (!self.visible || self.view.compact);
        if !keep {
            if let Some(d) = &mut self.drops {
                d.close();
            }
        }
        if self.drops.as_ref().is_some_and(|d| d.next.is_some_and(|t| t <= now)) {
            self.paint_drops();
        }
        if let Some(t) = self.drops.as_ref().and_then(|d| d.next) {
            min(t);
        }
        if let Some(t) = self.save_at {
            if t <= now {
                self.save_at = None;
                self.save_now();
            } else {
                min(t);
            }
        }
        // hidden in the tray: give memory back once
        if !self.visible && self.popup.is_none() && !self.trimmed {
            self.trimmed = true;
            platform::trim_memory();
        }
        // shown, but nothing has moved for a moment: drop scratch memory and trim once
        if let Some(m) = &mut self.main {
            if self.visible && !m.idle_trimmed {
                let at = m.active + IDLE_TRIM;
                if at <= now {
                    m.trim();
                    if self.popup.is_none() {
                        platform::trim_memory();
                    }
                    #[cfg(debug_assertions)]
                    {
                        let (private, peak, ws) = platform::memory_use();
                        eprintln!("memory: private {} KB, peak {} KB, working set {} KB", private / 1024, peak / 1024, ws / 1024);
                    }
                } else {
                    min(at);
                }
            }
        }
        el.set_control_flow(match wait {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }
}

fn build_tray(ctx: &Context, tx: mpsc::Sender<Msg>, accent: [u8; 3]) -> Option<tray_icon::TrayIcon> {
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    {
        let ctx = ctx.clone();
        let tx = Mutex::new(tx);
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button, button_state: MouseButtonState::Up, position, .. } = e {
                let m = match button {
                    MouseButton::Left => Msg::Toggle,
                    MouseButton::Right => Msg::Menu(position.x as i32, position.y as i32),
                    _ => return,
                };
                let _ = tx.lock().unwrap().send(m);
                ctx.request_repaint();
            }
        }));
    }
    let (rgba, w, h) = crate::icon::moon(32, accent);
    let icon = tray_icon::Icon::from_rgba(rgba, w, h).ok()?;
    TrayIconBuilder::new().with_icon(icon).with_tooltip("SlipTime").build().ok()
}
