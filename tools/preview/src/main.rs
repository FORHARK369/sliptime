#![allow(deprecated, dead_code)]
mod platform { pub fn flash(_h: isize) {} }
mod alert { pub fn play(_t: u32, _g: f32, _v: f32) {} }
mod toast { #[derive(Clone)] pub struct Toast { pub title: String, pub body: String, pub accent: [u8;3], pub dark: bool } pub fn show(_t: Toast) {} }
#[path = "../../../src/theme.rs"] mod theme;
#[path = "../../../src/i18n.rs"] mod i18n;
#[path = "../../../src/glass.rs"] mod glass;
#[path = "../../../src/chrome.rs"] mod chrome;
#[path = "../../../src/widgets.rs"] mod widgets;
#[path = "../../../src/timer.rs"] mod timer;
#[path = "../../../src/ui.rs"] mod ui;
#[path = "../../../src/raster.rs"] mod raster;
#[path = "../../../src/damage.rs"] mod damage;
#[path = "../../../src/menu.rs"] mod menu;
#[path = "../../../src/sizing.rs"] mod sizing;
#[path = "../../../src/drops.rs"] mod drops;
#[path = "../../../src/icon.rs"] mod icon;
#[path = "../../../src/halo.rs"] mod halo;
#[path = "../../../src/nudge.rs"] mod nudge;

use egui::*;
use std::time::{Duration, Instant};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Counts live heap bytes so `wiggle` can report what interaction leaves behind.
struct Count;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { let n = LIVE.fetch_add(l.size(), Relaxed) + l.size(); PEAK.fetch_max(n, Relaxed); System.alloc(l) }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { LIVE.fetch_sub(l.size(), Relaxed); System.dealloc(p, l) }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if n > l.size() { let v = LIVE.fetch_add(n - l.size(), Relaxed) + n - l.size(); PEAK.fetch_max(v, Relaxed); } else { LIVE.fetch_sub(l.size() - n, Relaxed); }
        System.realloc(p, l, n)
    }
}
#[global_allocator]
static A: Count = Count;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dark = args.get(1).map(|s| s == "dark").unwrap_or(true);
    let scene = args.get(2).cloned().unwrap_or("idle".into());
    let out = args.get(3).cloned().unwrap_or("/tmp/out.png".into());
    let glassy = args.get(4).map(|s| s == "glass").unwrap_or(false);
    i18n::set_en(args.get(5).map(|s| s == "en").unwrap_or(false));
    if scene == "icon" {
        // app icon source: `preview - icon out.png` (256 px or ICON_PX, default blue accent)
        let px = std::env::var("ICON_PX").ok().and_then(|v| v.parse().ok()).unwrap_or(256);
        let (rgba, w, h) = icon::moon(px, [0, 120, 212]);
        let f = std::fs::File::create(&out).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), w, h);
        e.set_color(png::ColorType::Rgba); e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&rgba).unwrap();
        return;
    }
    let ctx = Context::default();
    ctx.set_fonts(theme::fonts());
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });
    let accent = [0u8, 120, 212];
    let mut sleep = timer::SleepCfg::default();
    sleep.time = 2 * 60 + 1; sleep.enabled = true;
    if scene == "late" { use chrono::Timelike; let n = chrono::Local::now(); sleep.time = ((n.hour() * 60 + n.minute() + 1440 - 95) % 1440) as u32; }
    let h = timer::new(sleep);
    let mut view = ui::View { h: h.clone(), tab: if scene == "sleep" || scene == "late" { 1 } else { 0 }, cd: [0, 25, 0], sleep, pal: theme::Pal::new(dark, glassy, accent), accent, translucent: true, style: glassy as usize, pinned: scene == "mini-run", full_size: vec2(380.0, 640.0), cycle_cfg: timer::CycleCfg::default(), focus_open: scene == "focus", opacity: std::env::var("PREVIEW_OPACITY").ok().and_then(|v| v.parse().ok()).unwrap_or(if scene == "mini-faint" { 0.06 } else { 0.85 }), big_opacity: 1.0, text_theme: 0, lang: 0, shadow: std::env::var("PREVIEW_SHADOW").map(|v| v != "0").unwrap_or(true), tint: std::env::var("PREVIEW_TINT").ok().and_then(|v| v.parse().ok()).unwrap_or(chrome::DEFAULT_TINT), unpass_done: true, pass_paused: false, switch_to: None, opacity_shown: -10.0, passthrough: false, context_menu: false, compact: false, edge_hot: false, ghost: false, typed: String::new(), typed_at: -10.0, zoom: 1.0, nudge: true, pulse: std::env::var("PREVIEW_PULSE").ok().and_then(|v| v.parse::<f32>().ok()).map(|ph| Instant::now() - Duration::from_secs_f32(ph.clamp(0.0, 0.999) * nudge::PULSE_SECS)) };
    let total = Duration::from_secs(25 * 60);
    match scene.as_str() {
        "rest" => { let mut g = h.0.lock().unwrap(); g.countdown = timer::Countdown::Running { end: Instant::now() + Duration::from_secs(6 * 60 + 12), total: Duration::from_secs(600) }; g.cycle = Some(timer::Cycle { cfg: timer::CycleCfg::default(), round: 2, phase: timer::Phase::Rest }); }
        "run" | "mini-run" => h.0.lock().unwrap().countdown = timer::Countdown::Running { end: Instant::now() + Duration::from_secs(16 * 60 + 42), total },
        "done" | "mini-done" => h.0.lock().unwrap().countdown = timer::Countdown::Done { total },
        "mini-faint" => h.0.lock().unwrap().countdown = timer::Countdown::Running { end: Instant::now() + Duration::from_secs(16 * 60 + 42), total },
        _ => {}
    }
    let ppp = 2.0;
    let (lw, lh) = if scene == "mini-tiny" { (120.0, 40.0) } else if scene.starts_with("mini") { let p = vec2(2.0, 2.0) * chrome::SHADOW_PAD; let s = match std::env::var("PREVIEW_MINI").as_deref() { Ok("min") => sizing::MINI_MIN + p, Ok("max") => vec2((sizing::mini_max_h() * 2.0).round(), sizing::mini_max_h()) + p, _ => sizing::mini_default(chrome::SHADOW_PAD) }; (s.x, s.y) } else { (380.0, 640.0) };
    let (lw, lh) = if scene.starts_with("mini") && !view.shadow { (lw - 2.0 * chrome::SHADOW_PAD, lh - 2.0 * chrome::SHADOW_PAD) } else { (lw, lh) };
    view.compact = scene.starts_with("mini");
    let (lw, lh) = match std::env::var("PREVIEW_SIZE").ok().and_then(|v| { let mut it = v.split('x').map(|x| x.parse::<f32>().ok()); Some((it.next()??, it.next()??)) }) { Some(s) => s, None => (lw, lh) };
    let menu_scene = scene.starts_with("menu");
    let drops_scene = scene.starts_with("drops");
    // pointer: PREVIEW_PTR="x,y" (logical px), PREVIEW_DOWN=1 holds the primary button
    let ptr: Option<Pos2> = std::env::var("PREVIEW_PTR").ok().and_then(|v| { let mut it = v.split(',').map(|x| x.trim().parse::<f32>().ok()); Some(pos2(it.next()??, it.next()??)) });
    let down = std::env::var("PREVIEW_DOWN").is_ok();
    let t_end: f64 = std::env::var("PREVIEW_T").ok().and_then(|v| v.parse().ok()).unwrap_or(1.2);
    let side = match std::env::var("PREVIEW_SIDE").as_deref() { Ok("above") => drops::Side::Above, Ok("left") => drops::Side::Left, Ok("right") => drops::Side::Right, _ => drops::Side::Below };
    let mut dm = drops::Model { side, born: 0.0, closing: None, body: 0.85 };
    let mut model = menu::Model { tray: scene == "menu-tray", compact: scene != "menu-tray", visible: true, pinned: true, passthrough: false, autostart: true, style: glassy as usize, opacity: 0.72, big_opacity: 1.0, text_theme: 0, lang: 0, shadow: true, tint: chrome::DEFAULT_TINT, unpass_done: true, nudge: true, cd_secs: 25 * 60, focus_min: 45, break_min: chrome::BREAK_MIN, wheel: [0.0; 3], update: match std::env::var("PREVIEW_UPD").as_deref() { Ok("checking") => menu::Upd::Checking, Ok("available") => menu::Upd::Available, Ok("down") => menu::Upd::Downloading(0.6), Ok("ok") => menu::Upd::UpToDate, Ok("error") => menu::Upd::Error, _ => menu::Upd::Idle }, auto_update: true, page: (scene == "menu-set") as usize };
    let (lw, lh) = if menu_scene { (menu::WIDTH, menu::height(&model)) } else { (lw, lh) };
    let (lw, lh) = if drops_scene { let s = drops::size(side); (s.x, s.y) } else { (lw, lh) };
    let mut r = raster::Raster::default();
    let atlas: usize = std::env::var("PREVIEW_ATLAS").ok().and_then(|v| v.parse().ok()).unwrap_or(2048);
    // wiggle N: N frames of pointer sweeps and clicks, painted with damage like the app;
    // reports heap use and checks the partial repaints against one full repaint
    if let Some(n) = std::env::var("PREVIEW_WIGGLE").ok().and_then(|v| v.parse::<usize>().ok()) {
        let (w, hh) = ((lw * ppp) as usize, (lh * ppp) as usize);
        let mut dmg = damage::Damage::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(lw, lh));
        let mut painted = 0usize;
        let mut skipped = 0usize;
        let mut prev_down = false;
        let mut last_shapes = Vec::new();
        let base = LIVE.load(Relaxed);
        let mut after_warm = 0;
        let resize = std::env::var("PREVIEW_RESIZE").is_ok() && !scene.starts_with("mini");
        let mut side = atlas;
        let (mut w, mut hh, mut screen) = (w, hh, screen);
        let (mut lw, mut lh) = (lw, lh);
        for f in 0..n {
            let t = f as f64 / 60.0;
            if resize {
                // a live resize sweep between the base size and about 1.9x
                let k = 0.5 - 0.5 * (t * 0.9).cos() as f32;
                lw = (380.0 + 340.0 * k).round();
                lh = (640.0 + 560.0 * (k * 1.1).min(1.0)).round();
                w = (lw * ppp) as usize;
                hh = (lh * ppp) as usize;
                let z = chrome::content_zoom(vec2(lw, lh));
                if z != view.zoom { view.zoom = z; ctx.set_zoom_factor(z); side = if side == atlas { atlas - 1 } else { atlas }; }
                dmg.invalidate();
            }
            let zf = ctx.zoom_factor();
            screen = Rect::from_min_size(Pos2::ZERO, vec2(lw, lh) / zf);
            let _ = screen;
            let x = lw * 0.5 + (lw * 0.45) * (t * 1.7).sin() as f32;
            let y = lh * 0.5 + (lh * 0.45) * (t * 0.63).sin() as f32;
            let q = pos2(x, y) / zf;
            let down = (f / 20) % 3 == 1 && !scene.starts_with("mini");
            let mut input = RawInput { screen_rect: Some(screen), time: Some(t), max_texture_side: Some(side), ..Default::default() };
            input.events.push(Event::PointerMoved(q));
            if down != prev_down {
                input.events.push(Event::PointerButton { pos: q, button: PointerButton::Primary, pressed: down, modifiers: Default::default() });
                prev_down = down;
            }
            input.viewports.get_mut(&ViewportId::ROOT).map(|v| v.native_pixels_per_point = Some(ppp));
            let mut out = ctx.run_ui(input, |ui| { view.draw(ui); });
            r.set_textures(&out.textures_delta);
            if !out.textures_delta.is_empty() { dmg.invalidate(); }
            let shapes = std::mem::take(&mut out.shapes);
            last_shapes = shapes.clone();
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(w as f32, hh as f32) / out.pixels_per_point);
            match dmg.diff(&shapes, screen) {
                Some(d) => {
                    let sh = damage::touching(shapes, d);
                    let pp = out.pixels_per_point;
                    let prims = ctx.tessellate(sh, pp);
                    r.paint(w, hh, pp, &prims, Some(damage::to_px(d, pp, w, hh)));
                    painted += 1;
                }
                None => skipped += 1,
            }
            r.free_textures(&out.textures_delta);
            if f == 120 { after_warm = LIVE.load(Relaxed); }
        }
        let live = LIVE.load(Relaxed);
        let pp = ctx.pixels_per_point();
        let prims = ctx.tessellate(last_shapes, pp);
        let partial = r.buf.clone();
        r.paint(w, hh, pp, &prims, None);
        let diff = partial.iter().zip(&r.buf).filter(|(a, b)| {
            let d = |s: u32| ((**a >> s) & 0xFF) as i32 - ((**b >> s) & 0xFF) as i32;
            d(0).abs() > 2 || d(8).abs() > 2 || d(16).abs() > 2 || d(24).abs() > 2
        }).count();
        let atlas_px: usize = r.tex_pixels();
        eprintln!("frames {n}: painted {painted}, skipped {skipped}; heap live {} KB (after warm-up {} KB, start {} KB), peak {} KB; font atlas {} px ({} KB); damage mismatch {diff} px",
            live / 1024, after_warm / 1024, base / 1024, PEAK.load(Relaxed) / 1024, atlas_px, atlas_px * 4 / 1024);
        let px = raster::to_rgba(&partial);
        let f = std::fs::File::create(&out).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), w as u32, hh as u32);
        e.set_color(png::ColorType::Rgba); e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&px).unwrap();
        return;
    }
    if !scene.starts_with("mini") && !menu_scene && !drops_scene {
        let z = chrome::content_zoom(vec2(lw, lh));
        view.zoom = z;
        ctx.set_zoom_factor(z);
    }
    let mut last = None;
    for frame in 0..30 {
        let zf = ctx.zoom_factor();
        let now = if drops_scene { t_end * frame as f64 / 29.0 } else { frame as f64 / 30.0 };
        let mut input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(lw, lh) / zf)), time: Some(now), max_texture_side: Some(atlas), ..Default::default() };
        if let Some(q) = ptr.map(|q| q / zf) {
            input.events.push(Event::PointerMoved(q));
            // PREVIEW_WHEEL="n" wheel notches (or "n px" touchpad pixels) at the pointer, frames 5..
            if let Ok(wv) = std::env::var("PREVIEW_WHEEL") {
                let px = wv.ends_with("px");
                let n: f32 = wv.trim_end_matches("px").trim().parse().unwrap_or(0.0);
                if (5..10).contains(&frame) {
                    let unit = if px { MouseWheelUnit::Point } else { MouseWheelUnit::Line };
                    input.events.push(Event::MouseWheel { unit, delta: vec2(0.0, n / 5.0), phase: TouchPhase::Move, modifiers: Default::default(), source: MouseWheelSource::Unknown });
                }
            }
            if down && frame == 12 {
                input.events.push(Event::PointerButton { pos: q, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
            }
        }
        input.viewports.get_mut(&ViewportId::ROOT).map(|v| v.native_pixels_per_point = Some(ppp));
        let pal = view.pal;
        let mut out = ctx.run_ui(input, |ui| { if menu_scene { menu::draw(ui, &pal, &mut model); } else if drops_scene { drops::draw(ui, &pal, &mut dm, now); } else { view.draw(ui); } });
        r.set_textures(&out.textures_delta);
        last = Some(ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point));
    }
    let (w, hh) = ((lw * ppp) as usize, (lh * ppp) as usize);
    let t0 = Instant::now();
    r.paint(w, hh, ctx.pixels_per_point(), &last.unwrap(), None);
    eprintln!("paint {}x{}: {:?}", w, hh, t0.elapsed());
    let px = raster::to_rgba(&r.buf);
    let f = std::fs::File::create(&out).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(f), w as u32, hh as u32);
    e.set_color(png::ColorType::Rgba); e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(&px).unwrap();
}
