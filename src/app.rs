//! The window shell: winit for the window and input, egui for layout, our CPU rasterizer
//! for pixels, GDI (Windows) or a CALayer (macOS) to put them on screen. No GPU context is
//! created unless the `gpu` build asks for one (Windows).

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
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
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
    /// break nudge (missing = on)
    nudge: Option<bool>,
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
    /// work area (physical l, t, r, b) and scale of the monitor each rect was saved on
    big_work: Option<(i32, i32, i32, i32, f32)>,
    mini_work: Option<(i32, i32, i32, i32, f32)>,
    /// closed as the mini clock
    mode_mini: Option<bool>,
    /// the window was last given its place by an edge resize that changed its mode: it
    /// reopens at `win` (on `win_work`), and `big` / `mini` stay the places the user chose
    adhoc: Option<bool>,
    /// the tray icon was promoted out of the overflow once (Windows 11); never again
    tray_promoted: Option<bool>,
    /// automatic updates (default on), and real starts so far (an update relaunch does not
    /// count): the background check runs on every third
    auto_update: Option<bool>,
    launches: Option<u32>,
    win_work: Option<(i32, i32, i32, i32, f32)>,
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
/// A menu opened from a click-through corner closes after the pointer stays away this long.
const CORNER_MENU_LINGER: Duration = Duration::from_millis(500);

struct Surface {
    window: Arc<Window>,
    hwnd: isize,
    state: egui_winit::State,
    info: ViewportInfo,
    raster: Raster,
    damage: crate::damage::Damage,
    #[cfg(all(windows, feature = "gpu"))]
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
            #[cfg(all(windows, feature = "gpu"))]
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
        #[cfg(all(windows, feature = "gpu"))]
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
    /// opened from a click-through corner: closes once the pointer stays away for a moment
    corner: bool,
    /// since when the pointer has been off both the menu and the corner
    away: Option<Instant>,
}

impl Drop for Popup {
    fn drop(&mut self) {
        platform::forget_frame(self.s.hwnd);
    }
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
    big_work: Option<(i32, i32, i32, i32, f32)>,
    mini_work: Option<(i32, i32, i32, i32, f32)>,
    /// a mode switch is moving the window (target mode, since when): sizes on the way are
    /// neither recorded nor taken as a size-driven mode change
    switching: Option<(bool, Instant)>,
    /// the current mode came from an edge resize and the window sits where that left it:
    /// its rect is not the mode's remembered one until the user places it on purpose
    adhoc: bool,
    /// a mouse-held move/resize is under way: both modes' remembered rects as it began, and
    /// whether it has changed the mode (then nothing it did counts as a placement)
    gesture: Option<Gesture>,
    /// last rect seen by record_rect (tells a move from a resize)
    seen: Option<(i32, i32, f32, f32)>,
    /// macOS: a resize changed the mode; no second change until the mouse is released
    flip_lock: bool,
    tray_promoted: bool,
    auto_update: bool,
    /// background update check due at (once per run, on every third start)
    upd_next: Option<Instant>,
    launches: u32,
    /// a staged update waits for a quiet moment: when to look again
    upd_idle_next: Option<Instant>,
    /// the monitor the window is on, and its rect there (physical l, t, r, b)
    mon: Option<platform::Monitor>,
    mon_rect: Option<(i32, i32, i32, i32)>,
    /// moved to another monitor while a button is held (a drag): adapt once it is released
    mon_pending: bool,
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
    mods: winit::keyboard::ModifiersState,
    /// break nudge: use counter, its next check, and the clocks of the last check
    nudge: crate::nudge::Counter,
    nudge_next: Instant,
    nudge_seen: (Instant, std::time::SystemTime),
}

#[derive(Clone, Copy)]
struct Gesture {
    big: Option<(i32, i32, f32, f32)>,
    big_work: Option<(i32, i32, i32, i32, f32)>,
    mini: Option<(i32, i32, f32, f32)>,
    mini_work: Option<(i32, i32, i32, i32, f32)>,
    flipped: bool,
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
        nudge: saved.nudge.unwrap_or(true),
        pulse: None,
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
    let mini_win = saved.win.filter(|w| !crate::chrome::big_sized(egui::vec2(w.2, w.3)));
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
    let compact = saved.mode_mini.unwrap_or_else(|| {
        let r = if saved.win.is_some() { saved.win } else { None };
        r.is_some_and(|w| !crate::chrome::big_sized(egui::vec2(w.2, w.3)))
    });
    let adhoc = saved.adhoc.unwrap_or(false) && saved.win.is_some();
    let relaunch = std::env::args().any(|a| a == "--updated");
    let launches = saved.launches.unwrap_or(0).wrapping_add(if relaunch { 0 } else { 1 });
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
        big_work: saved.big_work,
        mini_work: saved.mini_work,
        switching: None,
        adhoc,
        gesture: None,
        seen: None,
        flip_lock: false,
        tray_promoted: false,
        nudge: crate::nudge::Counter::default(),
        nudge_next: Instant::now() + Duration::from_secs(crate::nudge::TICK),
        nudge_seen: (Instant::now(), std::time::SystemTime::now()),
        auto_update: saved.auto_update.unwrap_or(true),
        upd_next: (launches % 3 == 0).then(|| Instant::now() + Duration::from_secs(20)),
        launches,
        upd_idle_next: None,
        mon: None,
        mon_rect: None,
        mon_pending: false,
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
        mods: Default::default(),
    };
    app.view.compact = compact;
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
        s.nudge = Some(v.nudge);
        s.running = timer::to_saved(v.countdown());
        if s.running.is_some() {
            let g = v.h.0.lock().unwrap();
            s.phase = g.cycle.map(|c| (c.round, c.phase == timer::Phase::Rest));
            s.brk = g.brk.then_some(true);
        }
        s.full = Some((v.full_size.x, v.full_size.y));
        s.big = self.big_rect;
        s.mini = self.mini_rect;
        s.big_work = self.big_work;
        s.mini_work = self.mini_work;
        s.mode_mini = Some(self.view.compact);
        s.adhoc = Some(self.adhoc);
        if self.tray_promoted {
            s.tray_promoted = Some(true);
        }
        s.auto_update = Some(self.auto_update);
        s.launches = Some(self.launches);
        s.mini_pad = Some(crate::chrome::SHADOW_PAD);
        s.tint = Some((v.tint * 100.0).round() / 100.0);
        if let Some(m) = &self.main {
            if let Ok(p) = m.window.outer_position() {
                let sz = m.window.inner_size().to_logical::<f32>(m.window.scale_factor());
                s.win = Some((p.x, p.y, sz.width, sz.height));
                let (l, t, r, b) = platform::window_rect(m.hwnd);
                let mon = platform::monitor_at((l + r) / 2, (t + b) / 2);
                s.win_work = Some((mon.work.0, mon.work.1, mon.work.2, mon.work.3, mon.scale as f32));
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
        platform::taskbar_reset();
        if let Some(m) = &mut self.main {
            m.invalidate();
            m.window.set_visible(true);
            m.window.set_minimized(false);
            m.window.focus_window();
        }
        // first frame right away, so the window never shows an empty backdrop
        self.paint_main();
    }

    /// Something was started from the tray while the window is hidden: show it in its
    /// current mode and place, the same way the tray's show does.
    fn reveal(&mut self) {
        if !self.visible {
            self.popup = None;
            self.show();
        }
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
            p.model.nudge = v.nudge;
        }
        // click-through belongs to the mini clock; the full window always takes the mouse
        let through_on = self.through_on();
        if !self.view.compact && self.pass_until.is_some() {
            self.pass_until = None;
            self.view.pass_paused = false;
        }
        platform::set_wide_band(through_on);
        let Some(m) = self.main.as_mut() else { return };
        if !self.visible {
            self.next_poll = None;
            return;
        }
        platform::set_frame(m.hwnd, self.view.compact);
        platform::set_size_rules(m.hwnd, self.view.compact, if self.view.shadow { crate::chrome::SHADOW_PAD } else { 0.0 });
        platform::set_spaces(m.hwnd, self.view.compact);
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
        platform::set_pinned(self.view.pinned);
        // a mini clock lifted over the shown desktop is topmost without the pin
        let top = self.view.pinned || (self.view.compact && platform::lifted());
        if platform::is_topmost(m.hwnd) != top {
            m.window.set_window_level(if self.view.pinned { winit::window::WindowLevel::AlwaysOnTop } else { winit::window::WindowLevel::Normal });
        }
        // click-through: the corners are polled while it is in effect (mini clock only)
        if through_on {
            if self.next_poll.is_none() {
                self.next_poll = Some(Instant::now());
            }
        } else {
            self.next_poll = None;
            self.view.edge_hot = false;
            self.view.ghost = false;
        }
        let v = &self.view;
        // a resize that crossed into the mini clock keeps the mouse until the button is released
        let through = through_on && !v.edge_hot && self.pass_until.is_none() && self.gesture.is_none();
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
        if self.through_on() && self.view.unpass_done && self.visible {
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

    /// Break nudge check, every nudge::TICK seconds whatever the window does (no thread,
    /// no frames): feeds the use counter and starts a pulse on the mini clock when one is due.
    fn nudge_tick(&mut self, now: Instant) -> Option<Instant> {
        if !self.view.nudge {
            self.nudge = crate::nudge::Counter::default();
            self.nudge_next = now + Duration::from_secs(crate::nudge::TICK);
            return None;
        }
        if now < self.nudge_next {
            return Some(self.nudge_next);
        }
        let wall = std::time::SystemTime::now();
        let (i0, w0) = self.nudge_seen;
        // a suspended machine may stop the monotonic clock; the wall clock still moves
        let dt = now.duration_since(i0).as_secs_f64().max(wall.duration_since(w0).map_or(0.0, |d| d.as_secs_f64()));
        self.nudge_seen = (now, wall);
        self.nudge_next = now + Duration::from_secs(crate::nudge::TICK);
        let busy = matches!(self.view.countdown(), timer::Countdown::Running { .. });
        let shown = self.visible && self.view.compact && self.main.as_ref().is_some_and(|m| m.window.is_minimized() != Some(true));
        let tick = crate::nudge::Tick { dt, idle: platform::idle_secs() as f64, busy, shown };
        if self.nudge.step(tick) {
            self.view.pulse = Some(now);
            if let Some(m) = &self.main {
                m.window.request_redraw();
            }
        }
        Some(self.nudge_next)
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
            Msg::TrayShow => {
                self.popup = None;
                self.show();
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
            Msg::Nudge => self.view.nudge = !self.view.nudge,
            Msg::Shadow => {
                self.view.shadow = !self.view.shadow;
                let d = if self.view.shadow { crate::chrome::SHADOW_PAD } else { -crate::chrome::SHADOW_PAD };
                self.grow_mini(d);
                self.compact_applied = None;
            }
            Msg::StartCountdown(secs) => {
                let total = Duration::from_secs(secs.max(1));
                self.view.start(timer::Countdown::Running { end: Instant::now() + total, total }, None);
                self.reveal();
            }
            Msg::StartFocus(min) => {
                self.view.start_cycle_with(min);
                self.reveal();
            }
            Msg::StartBreak(min) => {
                self.view.start_break(Duration::from_secs(min.max(1) as u64 * 60));
                self.reveal();
            }
            Msg::Mini => {
                if !self.visible {
                    self.show();
                }
                let to = !self.view.compact;
                self.switch_mode(to, false);
            }
            Msg::Autostart => platform::set_autostart(!platform::autostart_enabled()),
            Msg::Update => {
                let proxy = Mutex::new(self.proxy.lock().unwrap().clone());
                let wake = move || {
                    let _ = proxy.lock().unwrap().send_event(Wake::Popup(Duration::ZERO));
                };
                let tx = Mutex::new(self.tx.clone());
                let ctx = self.ctx.clone();
                let quit = move || {
                    let _ = tx.lock().unwrap().send(Msg::Quit);
                    ctx.request_repaint();
                };
                crate::update::click(Box::new(wake), Box::new(quit));
            }
            Msg::TrayPromoted => self.tray_promoted = true,
            Msg::AutoUpdate => self.auto_update = !self.auto_update,
            Msg::Menu(x, y) | Msg::TrayMenu(x, y) => {
                if self.popup.is_some() {
                    self.popup = None;
                } else {
                    self.open_menu(el, x, y, matches!(m, Msg::TrayMenu(..)));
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

    /// `tray`: opened from the tray icon (quick-start row at the bottom in either mode).
    fn open_menu(&mut self, el: &ActiveEventLoop, x: i32, y: i32, tray: bool) {
        let model = menu::Model {
            tray,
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
            nudge: self.view.nudge,
            cd_secs: { let t = self.view.cd_total().as_secs(); if t == 0 { 25 * 60 } else { t } },
            focus_min: self.view.cycle_cfg.focus,
            break_min: crate::chrome::BREAK_MIN,
            wheel: [0.0; 3],
            page: 0,
            update: crate::update::state(),
            auto_update: self.auto_update,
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
        let (px, py) = if tray {
            let m = platform::monitor_at(x, y);
            tray_menu_pos(x, y, pw, ph, m.rect, m.work)
        } else {
            let (l, t, r, b) = platform::work_area_at(x, y);
            (if x + pw > r { (x - pw).max(l) } else { x }, if y + ph > b { (y - ph).max(t) } else { y })
        };
        let attrs = Window::default_attributes()
            .with_title("SlipTime")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_visible(false)
            .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
            .with_inner_size(LogicalSize::new(lw, lh))
            .with_position(PhysicalPosition::new(px, py));
        #[cfg(windows)]
        let attrs = {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs.with_skip_taskbar(true)
        };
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
        let corner = !tray && self.through_on() && self.view.edge_hot;
        self.popup = Some(Popup { s, ctx, model, focused_once: false, close: false, opened: Instant::now(), corner, away: None });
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
        let want = if self.view.compact { 1.0 } else { crate::chrome::content_zoom(egui::vec2(logical.width, logical.height)) };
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
        self.settle_switch();
        if let Some(to_mini) = self.view.switch_to.take() {
            if to_mini != self.view.compact {
                self.switch_mode(to_mini, false);
            }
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
        model.update = crate::update::state();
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

    /// The mini clock's shadow margin (logical px) with the current setting.
    fn mini_pad(&self) -> f32 {
        if self.view.shadow {
            crate::chrome::SHADOW_PAD
        } else {
            0.0
        }
    }

    /// The monitor the window is on now.
    fn here(&self) -> Option<platform::Monitor> {
        let m = self.main.as_ref()?;
        let (l, t, r, b) = platform::window_rect(m.hwnd);
        Some(platform::monitor_at((l + r) / 2, (t + b) / 2))
    }

    /// The shadow margin came or went: grow or shrink the mini clock's window by `d` logical
    /// px on every side, so the clock itself stays where it is and keeps its size.
    fn grow_mini(&mut self, d: f32) {
        let sf = self.main.as_ref().map_or(1.0, |m| m.window.scale_factor());
        let dp = (d as f64 * sf).round() as i32;
        if let Some((x, y, w, h)) = self.mini_rect {
            self.mini_rect = Some((x - dp, y - dp, w + 2.0 * d, h + 2.0 * d));
        }
        if self.visible && self.view.compact {
            if let Some((x, y, w, h)) = self.current_rect() {
                let Some(m) = &self.main else { return };
                let _ = m.window.request_inner_size(LogicalSize::new(w + 2.0 * d, h + 2.0 * d));
                m.window.set_outer_position(PhysicalPosition::new(x - dp, y - dp));
                self.seen = None;
                self.transition = true;
            }
        }
    }

    /// A mode switch's own resize has landed (or is taking too long to): back to normal.
    fn settle_switch(&mut self) {
        let Some((to, at)) = self.switching else { return };
        let pad = self.mini_pad();
        let fits = self.current_rect().is_some_and(|r| {
            let size = egui::vec2(r.2, r.3);
            !crate::sizing::flips(to, size, pad) && (to || crate::chrome::big_sized(size))
        });
        if fits || at.elapsed() > Duration::from_millis(800) {
            self.switching = None;
            self.seen = None;
        }
    }

    /// A mouse-held move or resize starts: remember both modes' rects as they are, so a drag
    /// that ends up changing the mode can take back what it recorded on the way.
    fn note_gesture(&mut self) {
        if self.gesture.is_none() && self.visible && platform::mouse_down() {
            self.gesture = Some(Gesture { big: self.big_rect, big_work: self.big_work, mini: self.mini_rect, mini_work: self.mini_work, flipped: false });
        }
    }

    /// Moved or resized: remember it as the current mode's place, together with its monitor.
    /// Not while a switch is on its way, not for a size that belongs to the other mode, and,
    /// when an edge resize made this mode in place, only once the user places it on purpose:
    /// dragging the mini clock somewhere, or moving / resizing the full window in a later drag.
    fn record_rect(&mut self) {
        if !self.visible || self.main.as_ref().is_some_and(|m| m.window.is_minimized() == Some(true)) {
            return;
        }
        self.settle_switch();
        if self.switching.is_some() {
            return;
        }
        let Some(r) = self.current_rect() else { return };
        let prev = self.seen.replace(r);
        let Some(mon) = self.here() else { return };
        let mini = self.view.compact;
        if crate::sizing::flips(mini, egui::vec2(r.2, r.3), self.mini_pad()) {
            return;
        }
        if self.adhoc {
            let flipped = self.gesture.is_some_and(|g| g.flipped);
            if flipped || !platform::mouse_down() {
                return;
            }
            let Some(p) = prev else { return };
            let same_size = (p.2 - r.2).abs() < 0.5 && (p.3 - r.3).abs() < 0.5;
            let moved = same_size && (p.0, p.1) != (r.0, r.1) && !platform::live_sizing();
            let resized = !same_size;
            if !(moved || (!mini && resized)) {
                return;
            }
            self.adhoc = false;
        }
        let work = Some((mon.work.0, mon.work.1, mon.work.2, mon.work.3, mon.scale as f32));
        if mini {
            self.mini_rect = Some(r);
            self.mini_work = work;
        } else {
            self.big_rect = Some(r);
            self.big_work = work;
        }
    }

    /// The user resized the window across the mode threshold: that is a mode change, made
    /// through the same path as the buttons. Windows decides it inside the live resize
    /// (platform::take_size_flip); elsewhere the size decides it here.
    fn check_size_mode(&mut self) {
        let flip = platform::take_size_flip();
        self.settle_switch();
        if !self.visible || self.switching.is_some() {
            return;
        }
        let Some(m) = &self.main else { return };
        if m.window.is_minimized() == Some(true) {
            return;
        }
        let pad = self.mini_pad();
        let want = match flip {
            Some(to) => Some(to),
            None if cfg!(windows) || self.flip_lock => None,
            None => {
                let Some(r) = self.current_rect() else { return };
                crate::sizing::flips(self.view.compact, egui::vec2(r.2, r.3), pad).then_some(!self.view.compact)
            }
        };
        let Some(to) = want.filter(|to| *to != self.view.compact) else { return };
        self.switch_mode(to, true);
        if flip.is_none() {
            // no live hook resized it already: give it a size of its new mode, top-left fixed
            self.flip_lock = true;
            if let (Some(r), Some(m)) = (self.current_rect(), &self.main) {
                let s = crate::sizing::fit(egui::vec2(r.2, r.3), to, pad);
                let sf = m.window.scale_factor();
                self.put((r.0, r.1, (s.x as f64 * sf).round() as i32, (s.y as f64 * sf).round() as i32));
            }
        }
    }

    /// Put the window at a physical rect (x, y, w, h). Position first: a move onto a monitor
    /// with another scale rescales the window, and the size set after it is the one that stays.
    fn put(&mut self, (x, y, w, h): (i32, i32, i32, i32)) {
        let Some(m) = &self.main else { return };
        m.window.set_outer_position(PhysicalPosition::new(x, y));
        let _ = m.window.request_inner_size(PhysicalSize::new(w.max(1) as u32, h.max(1) as u32));
        m.window.set_outer_position(PhysicalPosition::new(x, y));
        self.mon = Some(platform::monitor_at(x + w / 2, y + h / 2));
        self.mon_rect = Some((x, y, x + w, y + h));
    }

    /// The one way the mode changes: buttons, double-click, menu, and a resize across the
    /// threshold (`by_resize`). A resize switch happens in place: the user already gave the
    /// window its new size and place, and neither mode's remembered rect changes (whatever
    /// that drag recorded on the way is taken back). Any other switch brings the mode back at
    /// its own remembered place and size, on the monitor the window is on now.
    fn switch_mode(&mut self, to_mini: bool, by_resize: bool) {
        if !self.visible {
            self.show();
        }
        if to_mini == self.view.compact {
            return;
        }
        if !by_resize {
            self.record_rect();
            let Some(m) = &self.main else { return };
            let sf = m.window.scale_factor();
            let (l, t, r, b) = platform::window_rect(m.hwnd);
            let here = platform::monitor_at((l + r) / 2, (t + b) / 2);
            let px = |v: f32| (v as f64 * sf).round() as i32;
            let pad = self.mini_pad();
            let (rect, work) = if to_mini { (self.mini_rect, self.mini_work) } else { (self.big_rect, self.big_work) };
            let rect = rect.unwrap_or_else(|| {
                if to_mini {
                    // first time: by the top-right corner of the full window
                    let s = crate::sizing::mini_default(pad);
                    (r - px(s.x) - px(16.0), t + px(16.0), s.x, s.y)
                } else {
                    let s = self.view.full_size;
                    (l, t, s.x, s.y)
                }
            });
            let from = work.map(platform::Monitor::from_saved).unwrap_or_else(|| platform::monitor_at(rect.0, rect.1));
            let target = place_on(rect, Some(from), here, to_mini, None, pad);
            self.switching = Some((to_mini, Instant::now()));
            self.adhoc = false;
            self.view.compact = to_mini;
            self.put(target);
        } else {
            if let Some(g) = &mut self.gesture {
                g.flipped = true;
                (self.big_rect, self.big_work, self.mini_rect, self.mini_work) = (g.big, g.big_work, g.mini, g.mini_work);
            }
            self.adhoc = true;
            self.view.compact = to_mini;
        }
        self.seen = None;
        if let Some(m) = &self.main {
            platform::set_size_rules(m.hwnd, to_mini, self.mini_pad());
        }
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
        self.save_at.get_or_insert(Instant::now() + Duration::from_secs(1));
    }

    /// Automatic updates: one background check about 20 s after every third start (a failed
    /// one waits for the next third start), and a staged update swapped in once nothing
    /// would be interrupted. Returns when to look again.
    fn auto_update_tick(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let _ = crate::update::take_auto_done();
        if !self.auto_update {
            return None;
        }
        crate::update::set_hidden(!self.visible);
        if self.upd_next.is_some_and(|t| t <= now) {
            self.upd_next = None;
            let proxy = Mutex::new(self.proxy.lock().unwrap().clone());
            crate::update::auto_check(Box::new(move || {
                let _ = proxy.lock().unwrap().send_event(Wake::Main(Duration::ZERO));
            }));
        }
        if crate::update::staged() {
            if self.upd_idle_next.is_none_or(|t| t <= now) {
                if self.quiet_for_update() {
                    self.save_now();
                    if crate::update::apply_staged() {
                        let _ = self.tx.send(Msg::Quit);
                        self.wake();
                        return None;
                    }
                }
                self.upd_idle_next = Some(now + Duration::from_secs(60));
            }
            return self.upd_idle_next.min(self.upd_next).or(self.upd_idle_next);
        }
        self.upd_next
    }

    /// Nothing an update restart would interrupt: no timer running or paused, no sleep
    /// reminder in the next 10 minutes, no menu or droplets open, and the window hidden or
    /// the user away for 3 minutes.
    fn quiet_for_update(&self) -> bool {
        if !matches!(self.view.countdown(), timer::Countdown::Idle | timer::Countdown::Done { .. }) || self.popup.is_some() || self.drops.is_some() {
            return false;
        }
        let s = self.view.sleep;
        if s.enabled {
            let n = chrono::Local::now().naive_local();
            if (timer::next_at(s.remind(), n) - n).num_minutes() < 10 {
                return false;
            }
        }
        !self.visible || platform::idle_secs() >= 180
    }

    /// Follow the window onto another monitor. Moved by a drag: wait for the release, then
    /// keep it where it was dropped. Moved any other way (monitor unplugged, keyboard snap,
    /// layout change): keep its place relative to the monitor. Either way it keeps its
    /// share of the screen when the two screens differ a lot, and stays fully on screen.
    fn track_monitor(&mut self) {
        if !self.visible || self.switching.is_some() {
            return;
        }
        let Some(m) = &self.main else { return };
        if m.window.is_minimized() == Some(true) {
            return;
        }
        let (l, t, r, b) = platform::window_rect(m.hwnd);
        if r <= l || b <= t {
            return;
        }
        let here = platform::monitor_at((l + r) / 2, (t + b) / 2);
        let (Some(old), Some((ol, ot, or, ob))) = (self.mon, self.mon_rect) else {
            self.mon = Some(here);
            self.mon_rect = Some((l, t, r, b));
            return;
        };
        if old.rect == here.rect {
            // same screen (its scale or work area may have changed: the system already
            // rescaled the window)
            self.mon = Some(here);
            self.mon_rect = Some((l, t, r, b));
            self.mon_pending = false;
            return;
        }
        if platform::mouse_down() {
            self.mon_pending = true;
            return;
        }
        let dropped = std::mem::take(&mut self.mon_pending);
        let sf = old.scale as f32;
        let rect = (ol, ot, (or - ol) as f32 / sf, (ob - ot) as f32 / sf);
        let center = dropped.then_some(((l + r) / 2, (t + b) / 2));
        let target = place_on(rect, Some(old), here, self.view.compact, center, self.mini_pad());
        self.put(target);
        self.transition = true;
        self.record_rect();
        if let Some(m) = &mut self.main {
            m.invalidate();
            m.window.request_redraw();
        }
    }

    /// Click-through is the mini clock's setting: it is in effect only while the mini clock is
    /// the mode, and the full window never lets clicks through.
    fn through_on(&self) -> bool {
        self.view.passthrough && self.view.compact
    }

    /// While clicks pass through, the four corners still catch the mouse, so the menu stays
    /// reachable with a right-click.
    fn poll_passthrough(&mut self) {
        let through_on = self.through_on();
        let Some(m) = &self.main else { return };
        if !through_on || !self.visible {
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
        // the mode it was closed in, at that mode's last rect (a size that does not fit the
        // mode falls back to the mode's default)
        // (left by an in-place resize switch: where that left it)
        let mini = self.view.compact;
        let pad = self.mini_pad();
        let (rect, work) = if self.adhoc {
            (self.saved.win, self.saved.win_work)
        } else if mini {
            (self.mini_rect.or(self.saved.win), self.mini_work)
        } else {
            (self.big_rect.or(self.saved.win), self.big_work)
        };
        let start_size = match rect.map(|r| egui::vec2(r.2, r.3)) {
            // a saved clock outside today's mini rules is clamped to them
            Some(s) if mini => crate::sizing::fit(s, true, pad),
            Some(s) if !crate::sizing::flips(false, s, pad) => s,
            _ if mini => crate::sizing::mini_default(pad),
            _ => self.view.full_size,
        };
        let mut vb = egui::ViewportBuilder::default()
            .with_title("SlipTime")
            .with_app_id("sliptime")
            .with_inner_size(start_size)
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
        #[cfg(all(windows, feature = "gpu"))]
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
        #[cfg(not(all(windows, feature = "gpu")))]
        let Ok(window) = egui_winit::create_window(&self.ctx, el, &vb) else {
            el.exit();
            return;
        };
        // restore the last place: as it was when its monitor is still there, otherwise mapped
        // onto the monitor nearest to it
        let restore = rect.map(|r| {
            let to = platform::monitor_at(r.0 + 40, r.1 + 20);
            let from = work.map(platform::Monitor::from_saved).unwrap_or(to);
            place_on((r.0, r.1, start_size.x, start_size.y), Some(from), to, mini, None, pad)
        });
        #[allow(unused_mut)]
        let mut s = Surface::new(&self.ctx, window);
        #[cfg(all(windows, feature = "gpu"))]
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
        platform::set_size_rules(s.hwnd, mini, pad);
        self.main = Some(s);
        if let Some(r) = restore {
            self.put(r);
        }
        if show {
            if let Some(m) = &self.main {
                m.window.set_visible(true);
            }
            self.paint_main();
        }
        self.tray = build_tray(&self.ctx, self.tx.clone(), accent);
        if self.tray.is_some() && self.saved.tray_promoted != Some(true) {
            // first run: the icon goes next to the clock, not into the overflow; once only,
            // so a later choice to hide it stands
            let tx = Mutex::new(self.tx.clone());
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                if platform::promote_tray() {
                    let _ = tx.lock().unwrap().send(Msg::TrayPromoted);
                    ctx.request_repaint();
                }
            });
        }
        #[cfg(target_os = "macos")]
        {
            let tx = Mutex::new(self.tx.clone());
            let ctx = self.ctx.clone();
            platform::on_reopen(move || {
                let _ = tx.lock().unwrap().send(Msg::Show);
                ctx.request_repaint();
            });
            crate::toast::init();
        }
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
                WindowEvent::ModifiersChanged(mods) => self.mods = mods.state(),
                // macOS: Cmd+W closes the window (the app keeps running), Cmd+Q quits
                WindowEvent::KeyboardInput { event: winit::event::KeyEvent { state: winit::event::ElementState::Pressed, ref logical_key, .. }, .. }
                    if cfg!(target_os = "macos") && self.mods.super_key() =>
                {
                    let msg = match logical_key.as_ref() {
                        winit::keyboard::Key::Character("w") => Some(Msg::Hide),
                        winit::keyboard::Key::Character("q") => Some(Msg::Quit),
                        _ => None,
                    };
                    if let Some(msg) = msg {
                        let _ = self.tx.send(msg);
                        self.wake();
                    }
                }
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
                    self.note_gesture();
                    self.save_at.get_or_insert(Instant::now() + Duration::from_secs(2));
                    if resized {
                        self.check_size_mode();
                        self.record_rect();
                    }
                    self.track_monitor();
                    self.drops_anchor_moved();
                }
                WindowEvent::Moved(_) => {
                    self.note_gesture();
                    self.record_rect();
                    self.track_monitor();
                    self.drops_anchor_moved();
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

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.save_now();
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        while let Ok(m) = self.rx.try_recv() {
            self.apply(el, m);
        }
        self.check_ends();
        let upd_wait = self.auto_update_tick();
        if (self.gesture.is_some() || self.flip_lock) && !platform::mouse_down() {
            self.gesture = None;
            self.flip_lock = false;
        }
        let now = Instant::now();
        if self.pass_until.is_some_and(|t| t <= now) {
            self.resume_passthrough();
        }
        if self.next_poll.is_some_and(|t| t <= now) {
            self.poll_passthrough();
        }
        let mut mon_wake = None;
        if self.mon_pending {
            if platform::mouse_down() {
                mon_wake = Some(now + Duration::from_millis(80));
            } else {
                self.track_monitor();
            }
        }
        let mut wait: Option<Instant> = match (self.next_poll, self.pass_until) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let behind = self.sample_behind(now);
        let nudge_at = self.nudge_tick(now);
        let mut min = |t: Instant| wait = Some(wait.map_or(t, |w| w.min(t)));
        if let Some(t) = nudge_at {
            min(t);
        }
        if let Some(t) = behind {
            min(t);
        }
        if let Some(t) = mon_wake {
            min(t);
        }
        if let Some(t) = upd_wait {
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
        // a menu opened from a click-through corner closes once the pointer has stayed off
        // both the menu and the corner for half a second
        let corner_hit = |s: &Self, x: i32, y: i32| {
            s.through_on() && s.main.as_ref().is_some_and(|m| !matches!(platform::edge_hit(m.hwnd, x, y), HT_NOWHERE | HT_CLIENT))
        };
        if self.popup.as_ref().is_some_and(|p| p.corner) {
            let (x, y) = platform::cursor_pos();
            let p = self.popup.as_ref().unwrap();
            let (l, t, r, b) = platform::window_rect(p.s.hwnd);
            let near = (x >= l && x < r && y >= t && y < b) || corner_hit(self, x, y) || platform::mouse_down();
            let p = self.popup.as_mut().unwrap();
            if near {
                p.away = None;
                min(now + Duration::from_millis(50));
            } else {
                let since = *p.away.get_or_insert(now);
                if now.duration_since(since) >= CORNER_MENU_LINGER {
                    self.popup = None;
                } else {
                    min(now + Duration::from_millis(50));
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
            crate::halo::release();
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

/// Place a rect saved on monitor `from` (physical x, y and logical w, h) on monitor `to`
/// as a physical (x, y, w, h). The mini clock keeps its logical size; the full window keeps it
/// on a like-sized screen and its share of the work area on a clearly bigger or smaller one. It keeps its relative place
/// (a window docked to an edge stays docked) or, given `center`, stays centred there; it
/// never leaves the work area and keeps the mode's size rules (crate::sizing, mini margin
/// `pad`) for that monitor.
fn place_on(r: (i32, i32, f32, f32), from: Option<platform::Monitor>, to: platform::Monitor, mini: bool, center: Option<(i32, i32)>, pad: f32) -> (i32, i32, i32, i32) {
    let (x, y) = (r.0, r.1);
    let (w, h) = (r.2 as f64, r.3 as f64);
    let logical = |m: platform::Monitor| ((m.work.2 - m.work.0) as f64 / m.scale, (m.work.3 - m.work.1) as f64 / m.scale);
    let (tw, th) = logical(to);
    let mut k = 1.0;
    let mut rel = None;
    if let Some(f) = from.filter(|f| (f.work, f.scale) != (to.work, to.scale)) {
        let (fw, fh) = logical(f);
        let share = (tw / fw).min(th / fh);
        if !mini && !(0.85..=1.18).contains(&share) {
            k = share.clamp(0.5, 2.0);
        }
        let frac = |p: i32, lo: i32, span: f64| if span > 1.0 { ((p - lo) as f64 / span).clamp(0.0, 1.0) } else { 0.5 };
        rel = Some((frac(x, f.work.0, (f.work.2 - f.work.0) as f64 - w * f.scale), frac(y, f.work.1, (f.work.3 - f.work.1) as f64 - h * f.scale)));
    }
    let s = crate::sizing::fit(egui::vec2((w * k) as f32, (h * k) as f32), mini, pad);
    let (nw, nh) = ((s.x as f64).min(tw), (s.y as f64).min(th));
    let (pw, ph) = ((nw * to.scale).round() as i32, (nh * to.scale).round() as i32);
    let (l, t, rr, b) = to.work;
    let (px, py) = match (center, rel) {
        (Some((cx, cy)), _) => (cx - pw / 2, cy - ph / 2),
        (None, Some((fx, fy))) => (l + (fx * (rr - l - pw) as f64).round() as i32, t + (fy * (b - t - ph) as f64).round() as i32),
        _ => (x, y),
    };
    (px.min(rr - pw).max(l), py.min(b - ph).max(t), pw, ph)
}

/// Top-left (physical) of a `pw` × `ph` menu opened from the tray at pointer (x, y): centred
/// on x and on the work-area side of a bottom or top taskbar, beside a left or right one,
/// otherwise below the point (above when it does not fit); always inside the work area.
fn tray_menu_pos(x: i32, y: i32, pw: i32, ph: i32, mon: (i32, i32, i32, i32), work: (i32, i32, i32, i32)) -> (i32, i32) {
    let (l, t, r, b) = work;
    let (px, py) = if x < l && l > mon.0 {
        (l, y - ph / 2)
    } else if x >= r && r < mon.2 {
        (r - pw, y - ph / 2)
    } else if y >= b {
        (x - pw / 2, b - ph)
    } else if y < t {
        (x - pw / 2, t)
    } else if y + ph <= b {
        (x - pw / 2, y)
    } else {
        (x - pw / 2, y - ph)
    };
    (px.min(r - pw).max(l), py.min(b - ph).max(t))
}

fn build_tray(ctx: &Context, tx: mpsc::Sender<Msg>, accent: [u8; 3]) -> Option<tray_icon::TrayIcon> {
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    {
        let ctx = ctx.clone();
        let tx = Mutex::new(tx);
        // one click opens the menu at once; a double-click shows the window instead (the
        // second click's own release is not another menu toggle)
        let dbl: Mutex<Option<std::time::Instant>> = Mutex::new(None);
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            let m = match e {
                TrayIconEvent::Click { button: MouseButton::Left | MouseButton::Right, button_state: MouseButtonState::Up, position, rect, .. } => {
                    if dbl.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_millis(600)) {
                        return;
                    }
                    // macOS: under the menu bar item; Windows: at the pointer
                    let _ = (position, rect);
                    #[cfg(target_os = "macos")]
                    let at = ((rect.position.x + rect.size.width as f64 / 2.0) as i32, (rect.position.y + rect.size.height as f64) as i32);
                    #[cfg(windows)]
                    let at = (position.x as i32, position.y as i32);
                    Msg::TrayMenu(at.0, at.1)
                }
                TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => {
                    *dbl.lock().unwrap() = Some(std::time::Instant::now());
                    Msg::TrayShow
                }
                _ => return,
            };
            let _ = tx.lock().unwrap().send(m);
            ctx.request_repaint();
        }));
    }
    let (rgba, w, h) = crate::icon::moon(32, accent);
    let icon = tray_icon::Icon::from_rgba(rgba, w, h).ok()?;
    let b = TrayIconBuilder::new().with_icon(icon).with_tooltip("SlipTime");
    // a template image takes the menu bar's own tint
    #[cfg(target_os = "macos")]
    let b = b.with_icon_as_template(true);
    b.build().ok()
}
