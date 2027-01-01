//! When a countdown ends, two small glass droplets bud off the mini clock (or off the
//! corner where the toast appears when no window is shown): "again" and "focus".
//! No panel, no frame: the popup is a per-pixel-alpha layered window, so only the droplets
//! themselves are drawn and every transparent pixel lets the mouse through.
//! They pop out on a spring with a liquid neck that snaps, wait 10 s, then shrink back.

// the droplet popup host is Windows-only; elsewhere only the drawing code is shared
#![cfg_attr(not(windows), allow(dead_code))]

use crate::glass;
use crate::theme::Pal;
use crate::widgets::{self, lerp_color, Icon};
use egui::{Color32, Id, Pos2, Rect, Sense, Ui, Vec2};

/// droplet diameter, gap between the two, distance from the clock edge, margin for the glow
pub const D: f32 = 30.0;
pub const GAP: f32 = 10.0;
pub const OFF: f32 = 7.0;
pub const PAD: f32 = 9.0;
/// how long they stay
pub const HOLD: f64 = 10.0;
const CLOSE: f64 = 0.32;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Side {
    Below,
    Above,
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Again,
    Focus,
}

#[derive(Clone, Copy, Debug)]
pub struct Model {
    pub side: Side,
    /// egui time the droplets were born, and when they started to leave
    pub born: f64,
    pub closing: Option<f64>,
    /// background strength of the droplets (follows the mini clock, with a floor)
    pub body: f32,
}

/// Logical size of the popup.
pub fn size(side: Side) -> Vec2 {
    let along = 2.0 * D + GAP + 2.0 * PAD;
    let across = OFF + D + PAD;
    match side {
        Side::Below | Side::Above => Vec2::new(along, across),
        Side::Left | Side::Right => Vec2::new(across, along),
    }
}

/// Under-damped step response: 0 -> 1 with a little overshoot, like a drop settling.
fn spring(t: f64, zeta: f64, hz: f64) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    let w = std::f64::consts::TAU * hz;
    let wd = w * (1.0 - zeta * zeta).sqrt();
    (1.0 - (-zeta * w * t).exp() * ((wd * t).cos() + zeta * w / wd * (wd * t).sin())) as f32
}

/// Draws the droplets into the whole of `ui`. Returns the action clicked and whether the
/// droplets are fully gone.
pub fn draw(ui: &mut Ui, pal: &Pal, m: &mut Model, now: f64) -> (Option<Act>, bool) {
    let full = ui.max_rect();
    let (edge, out, along) = match m.side {
        Side::Below => (Pos2::new(full.center().x, full.top()), Vec2::new(0.0, 1.0), Vec2::new(1.0, 0.0)),
        Side::Above => (Pos2::new(full.center().x, full.bottom()), Vec2::new(0.0, -1.0), Vec2::new(1.0, 0.0)),
        Side::Right => (Pos2::new(full.left(), full.center().y), Vec2::new(1.0, 0.0), Vec2::new(0.0, 1.0)),
        Side::Left => (Pos2::new(full.right(), full.center().y), Vec2::new(-1.0, 0.0), Vec2::new(0.0, 1.0)),
    };
    let age = now - m.born;
    if m.closing.is_none() && age >= HOLD {
        m.closing = Some(now);
    }
    let ck = m.closing.map_or(0.0, |c| ((now - c) / CLOSE).clamp(0.0, 1.0)) as f32;
    let leave = ck * ck;
    let p = ui.painter().clone();
    let mut act = None;
    let body_a = m.body.clamp(0.55, 1.0);
    let base = if pal.dark { Color32::from_rgba_unmultiplied(20, 20, 26, (200.0 * body_a) as u8) } else { Color32::from_rgba_unmultiplied(248, 248, 252, (215.0 * body_a) as u8) };

    for (i, (icon, a)) in [(Icon::Repeat, Act::Again), (Icon::Focus, Act::Focus)].into_iter().enumerate() {
        let tau = (age - 0.07 * i as f64).max(0.0);
        // size and travel each ride a spring; travel is a little slower so the drop swells
        // at the edge first, then lets go
        let grow = spring(tau, 0.42, 2.6) * (1.0 - leave);
        let go = spring(tau - 0.03, 0.5, 2.2) * (1.0 - 0.75 * leave);
        let sign = if i == 0 { -1.0 } else { 1.0 };
        let spread = (D + GAP) * 0.5 * (0.45 + 0.55 * go.min(1.15));
        let rad = D * 0.5 * grow.max(0.0);
        if rad < 0.6 {
            continue;
        }
        let root = edge + along * (sign * spread * 0.8);
        let c = edge + along * (sign * spread) + out * ((OFF + D * 0.5) * go).max(rad * 0.35);
        ui.set_opacity(1.0 - ck);

        // the neck: a tapering bridge of liquid to the clock edge that thins and snaps
        let neck = (1.0 - (tau / 0.3) as f32).clamp(0.0, 1.0) * (1.0 - ck);
        if neck > 0.01 {
            let w0 = D * 0.42 * neck;
            let w1 = rad * (0.55 + 0.3 * neck);
            let n = Vec2::new(-out.y, out.x) * sign.signum();
            let quad = vec![root - n * w0, root + n * w0, c + n * w1, c - n * w1];
            let col = if pal.glass { lerp_color(base, Color32::from_white_alpha(if pal.dark { 40 } else { 160 }), 0.3) } else { pal.card };
            p.add(egui::Shape::convex_polygon(quad, col.gamma_multiply(neck.sqrt()), egui::Stroke::NONE));
            p.circle_filled(root, w0, col.gamma_multiply(neck));
        }

        let live = m.closing.is_none() && grow > 0.6;
        let hit = Rect::from_center_size(c, Vec2::splat(rad * 2.0));
        let resp = ui.interact(hit, Id::new(("drop", i)), if live { Sense::click() } else { Sense::hover() });
        let over = live && ui.input(|inp| inp.pointer.latest_pos()).is_some_and(|q| (q - c).length() <= rad + 1.0);
        let touch = glass::touch(ui, resp.id, over, over && resp.is_pointer_button_down_on());
        let sc = touch.scale();
        let primary = a == Act::Again;
        let fg;
        if pal.glass {
            // backing so the drop reads on any wallpaper (there is no OS blur behind it)
            p.circle_filled(c, rad * sc, base);
            glass::orb_t(&p, c, rad, pal.dark, primary.then_some(pal.accent), &touch);
            fg = pal.text;
        } else if primary {
            p.circle_filled(c, rad * sc, lerp_color(pal.accent, Color32::WHITE, 0.12 * touch.hover));
            fg = pal.on_accent;
        } else {
            let c0 = Color32::from_rgba_unmultiplied(pal.solid_bg.r(), pal.solid_bg.g(), pal.solid_bg.b(), 240);
            p.circle_filled(c, rad * sc, lerp_color(c0, pal.hover, touch.hover));
            p.circle_stroke(c, rad * sc - 0.5, egui::Stroke::new(1.0, pal.card_stroke));
            fg = pal.text;
        }
        widgets::draw_icon(&p, c, D * 0.17 * grow.clamp(0.0, 1.2) * sc, icon, fg);
        if over {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if live && over && resp.clicked() {
            act = Some(a);
        }
    }
    ui.set_opacity(1.0);
    if act.is_some() && m.closing.is_none() {
        m.closing = Some(now);
    }
    let gone = ck >= 1.0;
    if m.closing.is_some() || age < 1.0 {
        ui.ctx().request_repaint();
    } else {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((HOLD - age).max(0.01)));
    }
    (act, gone)
}

/// Pick the side with room and the popup's top-left (physical px), given the anchor's
/// rect and the work area it is on. `prefer_above` for the toast corner.
pub fn place(anchor: (i32, i32, i32, i32), work: (i32, i32, i32, i32), scale: f32, prefer_above: bool) -> (Side, i32, i32, i32, i32) {
    let (l, t, r, b) = anchor;
    let (wl, wt, wr, wb) = work;
    let fits = |s: Side| {
        let sz = size(s) * scale;
        match s {
            Side::Below => b + sz.y as i32 <= wb,
            Side::Above => t - sz.y as i32 >= wt,
            Side::Right => r + sz.x as i32 <= wr,
            Side::Left => l - sz.x as i32 >= wl,
        }
    };
    let order = if prefer_above { [Side::Above, Side::Below, Side::Left, Side::Right] } else { [Side::Below, Side::Above, Side::Right, Side::Left] };
    let side = order.into_iter().find(|s| fits(*s)).unwrap_or(order[0]);
    let sz = size(side) * scale;
    let (w, h) = (sz.x.ceil() as i32, sz.y.ceil() as i32);
    let (cx, cy) = ((l + r) / 2, (t + b) / 2);
    let clamp_x = |x: i32| x.min(wr - w).max(wl);
    let clamp_y = |y: i32| y.min(wb - h).max(wt);
    let (x, y) = match side {
        Side::Below => (clamp_x(cx - w / 2), b),
        Side::Above => (clamp_x(cx - w / 2), t - h),
        Side::Right => (r, clamp_y(cy - h / 2)),
        Side::Left => (l - w, clamp_y(cy - h / 2)),
    };
    (side, x, y, w, h)
}

#[cfg(windows)]
pub use host::Host;
#[cfg(not(windows))]
#[allow(unused_imports)]
pub use none::Host;

/// No popup host on this platform: the finish actions stay on the full window.
#[cfg(not(windows))]
#[allow(dead_code)]
mod none {
    use super::Act;
    use crate::theme::Pal;
    use std::time::{Duration, Instant};

    pub struct Host {
        pub next: Option<Instant>,
    }

    impl Host {
        pub fn open(_a: (i32, i32, i32, i32), _s: f32, _above: bool, _body: f32, _wake: impl Fn(Duration) + Send + Sync + 'static) -> Option<Host> {
            None
        }
        pub fn moved(&mut self, _a: (i32, i32, i32, i32), _above: bool, _s: f32) {}
        pub fn close(&mut self) {}
        pub fn schedule(&mut self, _d: Duration) {}
        pub fn frame(&mut self, _pal: &Pal) -> (Option<Act>, bool) {
            (None, true)
        }
    }
}

#[cfg(windows)]
mod host {
    use super::*;
    use crate::raster::Raster;
    use egui::{Context, RawInput, ViewportId};
    use std::cell::RefCell;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WM_MOUSELEAVE: u32 = 0x02A3;

    thread_local! {
        /// pointer events for the popup (the window lives on the UI thread), and a handle
        /// to wake the UI loop when they arrive
        static INBOX: RefCell<(Vec<egui::Event>, Option<Context>, f32, bool)> = RefCell::new((Vec::new(), None, 1.0, false));
    }

    pub struct Host {
        hwnd: HWND,
        pub ctx: Context,
        raster: Raster,
        pub model: Model,
        start: Instant,
        pub next: Option<Instant>,
        last: Instant,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        scale: f32,
        /// memory DC + DIB section kept across frames (recreated on size change)
        dib: Option<(HDC, HBITMAP, *mut u32, i32, i32)>,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    impl Host {
        /// `anchor`: screen rect (physical) the droplets bud from. `wake` is called with the
        /// delay egui asks for, to schedule the next frame.
        pub fn open(anchor: (i32, i32, i32, i32), scale: f32, prefer_above: bool, body: f32, wake: impl Fn(Duration) + Send + Sync + 'static) -> Option<Host> {
            let work = crate::platform::work_area_at((anchor.0 + anchor.2) / 2, (anchor.1 + anchor.3) / 2);
            let (side, x, y, w, h) = place(anchor, work, scale, prefer_above);
            unsafe {
                let hinst = GetModuleHandleW(std::ptr::null());
                let class = wide("SlipTimeDrops");
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(wndproc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: std::ptr::null_mut(),
                    hCursor: LoadCursorW(std::ptr::null_mut(), IDC_HAND),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class.as_ptr(),
                };
                RegisterClassW(&wc);
                let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
                let hwnd = CreateWindowExW(ex, class.as_ptr(), class.as_ptr(), WS_POPUP, x, y, w, h, std::ptr::null_mut(), std::ptr::null_mut(), hinst, std::ptr::null());
                if hwnd.is_null() {
                    return None;
                }
                let ctx = Context::default();
                ctx.global_style_mut(|s| s.interaction.selectable_labels = false);
                ctx.set_request_repaint_callback(move |info| wake(info.delay));
                INBOX.with(|b| {
                    let mut b = b.borrow_mut();
                    b.0.clear();
                    b.1 = Some(ctx.clone());
                    b.2 = scale;
                    b.3 = false;
                });
                let now = Instant::now();
                let mut host = Host {
                    hwnd,
                    ctx,
                    raster: Raster::default(),
                    model: Model { side, born: 0.0, closing: None, body },
                    start: now,
                    next: Some(now),
                    last: now,
                    x,
                    y,
                    w,
                    h,
                    scale,
                    dib: None,
                };
                host.model.born = 0.0;
                Some(host)
            }
        }

        /// Follow the anchor when the mini clock is dragged.
        pub fn moved(&mut self, anchor: (i32, i32, i32, i32), prefer_above: bool, scale: f32) {
            self.scale = scale;
            let work = crate::platform::work_area_at((anchor.0 + anchor.2) / 2, (anchor.1 + anchor.3) / 2);
            let (side, x, y, w, h) = place(anchor, work, self.scale, prefer_above);
            self.model.side = side;
            if (x, y, w, h) != (self.x, self.y, self.w, self.h) {
                (self.x, self.y, self.w, self.h) = (x, y, w, h);
                self.next = Some(Instant::now());
            }
        }

        pub fn close(&mut self) {
            if self.model.closing.is_none() {
                self.model.closing = Some(self.start.elapsed().as_secs_f64());
                self.next = Some(Instant::now());
            }
        }

        pub fn schedule(&mut self, d: Duration) {
            let min = Duration::from_millis(16);
            let at = if d.is_zero() { self.last + min } else { Instant::now() + d.max(min) };
            self.next = Some(self.next.map_or(at, |n| n.min(at)));
        }

        /// One frame: run egui, rasterize, hand the pixels to the compositor.
        /// Returns the action clicked and whether the droplets are gone.
        pub fn frame(&mut self, pal: &Pal) -> (Option<Act>, bool) {
            self.last = Instant::now();
            self.next = None;
            let now = self.start.elapsed().as_secs_f64();
            let events = INBOX.with(|b| std::mem::take(&mut b.borrow_mut().0));
            let lw = self.w as f32 / self.scale;
            let lh = self.h as f32 / self.scale;
            let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(lw, lh))), time: Some(now), events, max_texture_side: Some(2048), ..Default::default() };
            if let Some(v) = raw.viewports.get_mut(&ViewportId::ROOT) {
                v.native_pixels_per_point = Some(self.scale);
                v.focused = Some(false);
            }
            let model = &mut self.model;
            let mut res = (None, false);
            let mut out = self.ctx.run_ui(raw, |ui| res = draw(ui, pal, model, now));
            let delay = out.viewport_output.get(&ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(Duration::MAX);
            self.raster.set_textures(&out.textures_delta);
            let prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
            self.raster.paint(self.w as usize, self.h as usize, out.pixels_per_point, &prims, None);
            self.raster.free_textures(&out.textures_delta);
            // the faint outer fringe of the glow would still catch the mouse: drop it
            for px in self.raster.buf.iter_mut() {
                if (*px >> 24) < 6 {
                    *px = 0;
                }
            }
            unsafe { self.push() };
            if delay != Duration::MAX && !res.1 {
                self.schedule(delay);
            }
            res
        }

        unsafe fn push(&mut self) {
            let (w, h) = (self.raster.w as i32, self.raster.h as i32);
            if w == 0 || h == 0 {
                return;
            }
            let screen = GetDC(std::ptr::null_mut());
            if !matches!(self.dib, Some((.., dw, dh)) if dw == w && dh == h) {
                self.free_dib();
                let mem = CreateCompatibleDC(screen);
                let mut bi: BITMAPINFO = std::mem::zeroed();
                bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = w;
                bi.bmiHeader.biHeight = -h;
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                bi.bmiHeader.biCompression = BI_RGB;
                let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
                let bmp = CreateDIBSection(screen, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
                if bmp.is_null() || bits.is_null() {
                    DeleteDC(mem);
                    ReleaseDC(std::ptr::null_mut(), screen);
                    return;
                }
                SelectObject(mem, bmp as _);
                self.dib = Some((mem, bmp, bits as *mut u32, w, h));
            }
            if let Some((mem, _, bits, ..)) = self.dib {
                std::ptr::copy_nonoverlapping(self.raster.buf.as_ptr(), bits, (w * h) as usize);
                let pos = POINT { x: self.x, y: self.y };
                let size = SIZE { cx: w, cy: h };
                let src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
                UpdateLayeredWindow(self.hwnd, screen, &pos, &size, mem, &src, 0, &blend, ULW_ALPHA);
                if IsWindowVisible(self.hwnd) == 0 {
                    ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
            ReleaseDC(std::ptr::null_mut(), screen);
        }

        unsafe fn free_dib(&mut self) {
            if let Some((mem, bmp, ..)) = self.dib.take() {
                DeleteDC(mem);
                DeleteObject(bmp as _);
            }
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            unsafe {
                self.free_dib();
                DestroyWindow(self.hwnd);
            }
            INBOX.with(|b| {
                let mut b = b.borrow_mut();
                b.0.clear();
                b.1 = None;
            });
        }
    }

    fn post(e: egui::Event) {
        let ctx = INBOX.with(|b| {
            let mut b = b.borrow_mut();
            b.0.push(e);
            b.1.clone()
        });
        if let Some(c) = ctx {
            c.request_repaint();
        }
    }

    fn pos(lp: LPARAM) -> Pos2 {
        let x = (lp & 0xffff) as u16 as i16 as f32;
        let y = ((lp >> 16) & 0xffff) as u16 as i16 as f32;
        let s = INBOX.with(|b| b.borrow().2);
        Pos2::new(x / s, y / s)
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            // no frame, no erase: the window is exactly its layered pixels
            WM_NCCALCSIZE if wp != 0 => return 0,
            WM_NCPAINT => return 0,
            WM_NCACTIVATE => return DefWindowProcW(hwnd, msg, wp, -1),
            WM_ERASEBKGND => return 1,
            WM_MOUSEMOVE => {
                let tracking = INBOX.with(|b| std::mem::replace(&mut b.borrow_mut().3, true));
                if !tracking {
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    TrackMouseEvent(&mut t);
                }
                post(egui::Event::PointerMoved(pos(lp)));
                return 0;
            }
            WM_MOUSELEAVE => {
                INBOX.with(|b| b.borrow_mut().3 = false);
                post(egui::Event::PointerGone);
                return 0;
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let down = msg == WM_LBUTTONDOWN;
                if down {
                    SetCapture(hwnd);
                } else {
                    ReleaseCapture();
                }
                post(egui::Event::PointerButton { pos: pos(lp), button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() });
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}
