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
#[path = "../../../src/menu.rs"] mod menu;
#[path = "../../../src/drops.rs"] mod drops;

use egui::*;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dark = args.get(1).map(|s| s == "dark").unwrap_or(true);
    let scene = args.get(2).cloned().unwrap_or("idle".into());
    let out = args.get(3).cloned().unwrap_or("/tmp/out.png".into());
    let glassy = args.get(4).map(|s| s == "glass").unwrap_or(false);
    i18n::set_en(args.get(5).map(|s| s == "en").unwrap_or(false));
    let ctx = Context::default();
    ctx.set_fonts(theme::fonts());
    ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });
    let accent = [0u8, 120, 212];
    let mut sleep = timer::SleepCfg::default();
    sleep.time = 2 * 60 + 1; sleep.enabled = true;
    if scene == "late" { use chrono::Timelike; let n = chrono::Local::now(); sleep.time = ((n.hour() * 60 + n.minute() + 1440 - 95) % 1440) as u32; }
    let h = timer::new(sleep);
    let mut view = ui::View { h: h.clone(), tab: if scene == "sleep" || scene == "late" { 1 } else { 0 }, cd: [0, 25, 0], sleep, pal: theme::Pal::new(dark, glassy, accent), accent, translucent: true, style: glassy as usize, pinned: scene == "mini-run", full_size: vec2(380.0, 640.0), cycle_cfg: timer::CycleCfg::default(), focus_open: scene == "focus", opacity: if scene == "mini-faint" { 0.06 } else { 0.85 }, big_opacity: 1.0, text_theme: 0, lang: 0, shadow: true, unpass_done: true, pass_paused: false, expanding: false, opacity_shown: -10.0, passthrough: false, context_menu: false, compact: false, edge_hot: false, ghost: false, typed: String::new(), typed_at: -10.0 };
    let total = Duration::from_secs(25 * 60);
    match scene.as_str() {
        "rest" => { let mut g = h.0.lock().unwrap(); g.countdown = timer::Countdown::Running { end: Instant::now() + Duration::from_secs(6 * 60 + 12), total: Duration::from_secs(600) }; g.cycle = Some(timer::Cycle { cfg: timer::CycleCfg::default(), round: 2, phase: timer::Phase::Rest }); }
        "run" | "mini-run" => h.0.lock().unwrap().countdown = timer::Countdown::Running { end: Instant::now() + Duration::from_secs(16 * 60 + 42), total },
        "done" | "mini-done" => h.0.lock().unwrap().countdown = timer::Countdown::Done { total },
        "mini-faint" => h.0.lock().unwrap().countdown = timer::Countdown::Running { end: Instant::now() + Duration::from_secs(16 * 60 + 42), total },
        _ => {}
    }
    let ppp = 2.0;
    let (lw, lh) = if scene == "mini-tiny" { (120.0, 40.0) } else if scene.starts_with("mini") { (168.0, 68.0) } else { (380.0, 640.0) };
    let menu_scene = scene.starts_with("menu");
    let drops_scene = scene.starts_with("drops");
    // pointer: PREVIEW_PTR="x,y" (logical px), PREVIEW_DOWN=1 holds the primary button
    let ptr: Option<Pos2> = std::env::var("PREVIEW_PTR").ok().and_then(|v| { let mut it = v.split(',').map(|x| x.trim().parse::<f32>().ok()); Some(pos2(it.next()??, it.next()??)) });
    let down = std::env::var("PREVIEW_DOWN").is_ok();
    let t_end: f64 = std::env::var("PREVIEW_T").ok().and_then(|v| v.parse().ok()).unwrap_or(1.2);
    let side = match std::env::var("PREVIEW_SIDE").as_deref() { Ok("above") => drops::Side::Above, Ok("left") => drops::Side::Left, Ok("right") => drops::Side::Right, _ => drops::Side::Below };
    let mut dm = drops::Model { side, born: 0.0, closing: None, body: 0.85 };
    let mut model = menu::Model { compact: true, visible: true, pinned: true, passthrough: false, autostart: true, style: glassy as usize, opacity: 0.72, big_opacity: 1.0, text_theme: 0, lang: 0, shadow: true, unpass_done: true, cd_secs: 25 * 60, focus_min: 45, page: (scene == "menu-set") as usize };
    let (lw, lh) = if menu_scene { (menu::WIDTH, menu::height(&model)) } else { (lw, lh) };
    let (lw, lh) = if drops_scene { let s = drops::size(side); (s.x, s.y) } else { (lw, lh) };
    let mut r = raster::Raster::default();
    let mut last = None;
    for frame in 0..30 {
        let now = if drops_scene { t_end * frame as f64 / 29.0 } else { frame as f64 / 30.0 };
        let mut input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(lw, lh))), time: Some(now), ..Default::default() };
        if let Some(q) = ptr {
            input.events.push(Event::PointerMoved(q));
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
    r.paint(w, hh, ppp, &last.unwrap());
    eprintln!("paint {}x{}: {:?}", w, hh, t0.elapsed());
    let px = raster::to_rgba(&r.buf);
    let f = std::fs::File::create(&out).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(f), w as u32, hh as u32);
    e.set_color(png::ColorType::Rgba); e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(&px).unwrap();
}
