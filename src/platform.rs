//! Thin OS glue: backdrop, accent colour, frame, single instance, autostart. Windows here,
//! macOS in platform_mac.rs, harmless fallbacks elsewhere (the preview tool).

/// Hit-test codes shared with the app (WM_NCHITTEST values).
pub const HT_NOWHERE: u32 = 0;
pub const HT_CLIENT: u32 = 1;

/// Border hit-test codes (WM_NCHITTEST values, also used on macOS for the edge band).
pub const HT_LEFT: u32 = 10;
pub const HT_RIGHT: u32 = 11;
pub const HT_TOP: u32 = 12;
pub const HT_TOPLEFT: u32 = 13;
pub const HT_TOPRIGHT: u32 = 14;
pub const HT_BOTTOM: u32 = 15;
pub const HT_BOTTOMLEFT: u32 = 16;
pub const HT_BOTTOMRIGHT: u32 = 17;

/// Hit-test code for a screen point against a window body (physical l, t, r, b): a border
/// code on the band along its edge, HT_CLIENT inside, HT_NOWHERE outside. `scale`: physical
/// px per logical px; `wide`: click-through mode, where only the corner squares are border.
#[allow(dead_code)]
pub fn edge_code((l, t, r, b): (i32, i32, i32, i32), x: i32, y: i32, scale: f32, wide: bool) -> u32 {
    if x < l || x >= r || y < t || y >= b {
        return HT_NOWHERE;
    }
    let (w, h) = (r - l, b - t);
    if wide {
        // click-through: only the four corner squares catch the mouse
        let c = ((crate::chrome::HOT_CORNER * scale).round() as i32).min(w / 3).min(h / 3).max(1);
        let (cl, cr, ct, cb) = (x < l + c, x >= r - c, y < t + c, y >= b - c);
        return match (cl, cr, ct, cb) {
            (true, _, true, _) => HT_TOPLEFT,
            (_, true, true, _) => HT_TOPRIGHT,
            (true, _, _, true) => HT_BOTTOMLEFT,
            (_, true, _, true) => HT_BOTTOMRIGHT,
            _ => HT_CLIENT,
        };
    }
    let (edge, corner) = (crate::chrome::EDGE, crate::chrome::CORNER);
    // a tiny window keeps a usable middle
    let e = ((edge * scale).round() as i32).min(h / 4).min(w / 4).max(1);
    let c = ((corner * scale).round() as i32).min(w / 3).min(h / 3).max(e);
    let (on_l, on_r, on_t, on_b) = (x < l + e, x >= r - e, y < t + e, y >= b - e);
    let (near_l, near_r, near_t, near_b) = (x < l + c, x >= r - c, y < t + c, y >= b - c);
    if (on_t && near_l) || (on_l && near_t) {
        HT_TOPLEFT
    } else if (on_t && near_r) || (on_r && near_t) {
        HT_TOPRIGHT
    } else if (on_b && near_l) || (on_l && near_b) {
        HT_BOTTOMLEFT
    } else if (on_b && near_r) || (on_r && near_b) {
        HT_BOTTOMRIGHT
    } else if on_l {
        HT_LEFT
    } else if on_r {
        HT_RIGHT
    } else if on_t {
        HT_TOP
    } else if on_b {
        HT_BOTTOM
    } else {
        HT_CLIENT
    }
}

/// A monitor: its whole rect and work area (physical l, t, r, b) and its scale factor.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Monitor {
    pub rect: (i32, i32, i32, i32),
    pub work: (i32, i32, i32, i32),
    pub scale: f64,
}

impl Monitor {
    /// From a saved (work area, scale); the work area stands in for the monitor rect.
    pub fn from_saved(w: (i32, i32, i32, i32, f32)) -> Self {
        let r = (w.0, w.1, w.2, w.3);
        Monitor { rect: r, work: r, scale: (w.4 as f64).max(0.5) }
    }
}

#[cfg(windows)]
mod imp {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Graphics::Dwm::*;
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FlashWindowEx, FLASHWINFO, FLASHW_TIMERNOFG, FLASHW_TRAY};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Copy a premultiplied BGRA frame to the window (GDI keeps the alpha for DWM).
    pub fn present(hwnd: isize, w: usize, h: usize, buf: &[u32]) {
        use windows_sys::Win32::Graphics::Gdi::*;
        if hwnd == 0 || w == 0 || h == 0 || buf.len() < w * h {
            return;
        }
        unsafe {
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w as i32;
            bi.bmiHeader.biHeight = -(h as i32);
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB as u32;
            let dc = GetDC(hwnd as HWND);
            SetDIBitsToDevice(dc, 0, 0, w as u32, h as u32, 0, 0, 0, h as u32, buf.as_ptr() as _, &bi, DIB_RGB_COLORS);
            ReleaseDC(hwnd as HWND, dc);
        }
    }

    /// Non-client rendering by DWM: frame, border, rounded corners and the drop shadow.
    /// Off, the window is exactly its own pixels.
    unsafe fn set_nc_rendering(h: HWND, on: bool) {
        let policy: i32 = if on { DWMNCRP_ENABLED } else { DWMNCRP_DISABLED };
        DwmSetWindowAttribute(h, DWMWA_NCRENDERING_POLICY as u32, &policy as *const _ as _, 4);
    }

    /// `passthrough`: clicks go to whatever is under the window.
    /// `alpha` < 255 fades the whole window (backdrop included).
    /// Cheap to call often: the window style is only written when it differs (other code,
    /// winit included, may rewrite the extended style behind our back).
    pub fn set_layer(hwnd: isize, passthrough: bool, alpha: u8) {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        if hwnd == 0 {
            return;
        }
        unsafe {
            let h = hwnd as HWND;
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let layered = passthrough || alpha < 255;
            let mut want = ex & !((WS_EX_TRANSPARENT | WS_EX_LAYERED) as isize);
            if passthrough {
                want |= WS_EX_TRANSPARENT as isize;
            }
            if layered {
                want |= WS_EX_LAYERED as isize;
            }
            let mut cur_alpha = 255u8;
            if ex & WS_EX_LAYERED as isize != 0 {
                GetLayeredWindowAttributes(h, std::ptr::null_mut(), &mut cur_alpha, std::ptr::null_mut());
            }
            if want != ex {
                SetWindowLongPtrW(h, GWL_EXSTYLE, want);
            }
            if layered && (want != ex || cur_alpha != alpha) {
                SetLayeredWindowAttributes(h, 0, alpha, LWA_ALPHA);
            }
        }
    }

    // ------------------------------------------------------------ frame + hit test
    //
    // Every window of ours is subclassed here. The client area always covers the whole
    // window (WM_NCCALCSIZE), so there is no non-client strip left for Windows to paint, and
    // styles that would bring back a caption or caption buttons are masked out before they
    // apply (WM_STYLECHANGING): winit rewrites the style on level/visibility changes, and a
    // style that flips for even one frame shows a classic title bar.
    //
    // The main window also answers WM_NCHITTEST: a band along the border returns
    // HTLEFT/HTTOPRIGHT/... ahead of whatever widget is drawn underneath, and Windows runs
    // its own resize loop. Right-click on the band opens the menu instead. The mini clock's
    // shadow margin is not part of the window as far as the mouse goes.

    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};
    use std::sync::Mutex;
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;

    #[derive(Clone, Copy)]
    struct Sub {
        hwnd: isize,
        old: isize,
        bare: bool,
    }

    static SUBS: Mutex<Vec<Sub>> = Mutex::new(Vec::new());
    static MAIN: AtomicIsize = AtomicIsize::new(0);
    static INSET: AtomicI32 = AtomicI32::new(0);
    static WIDE_BAND: AtomicBool = AtomicBool::new(false);
    #[allow(clippy::type_complexity)]
    static ON_MENU: Mutex<Option<Box<dyn Fn(i32, i32) + Send>>> = Mutex::new(None);

    /// Click-through mode: only the corner squares catch the mouse.
    pub fn set_wide_band(on: bool) {
        WIDE_BAND.store(on, Ordering::Relaxed);
    }

    /// Transparent margin (physical px) around the main window's body: the mini clock's shadow.
    pub fn set_hit_inset(px: i32) {
        INSET.store(px.max(0), Ordering::Relaxed);
    }

    /// Hit-test code for a screen point: a resize code on the border band, HTCLIENT inside,
    /// HTNOWHERE outside the window (or in the main window's shadow margin).
    pub fn edge_hit(hwnd: isize, x: i32, y: i32) -> u32 {
        let (mut l, mut t, mut r, mut b) = window_rect(hwnd);
        if hwnd == MAIN.load(Ordering::Relaxed) {
            let i = INSET.load(Ordering::Relaxed);
            if r - l > 4 * i && b - t > 4 * i {
                (l, t, r, b) = (l + i, t + i, r - i, b - i);
            }
        }
        let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd as HWND) }.max(96) as f32 / 96.0;
        super::edge_code((l, t, r, b), x, y, dpi, WIDE_BAND.load(Ordering::Relaxed))
    }

    fn is_border(ht: u32) -> bool {
        (wm::HTLEFT..=wm::HTBOTTOMRIGHT).contains(&ht)
    }

    fn lp_xy(lp: LPARAM) -> (i32, i32) {
        ((lp & 0xFFFF) as u16 as i16 as i32, ((lp >> 16) & 0xFFFF) as u16 as i16 as i32)
    }

    /// The style a window of ours may have: never a maximize box, always a minimize box (the
    /// taskbar minimizes only windows with one). A framed window has no system menu: with a
    /// caption and the frame extended over the client, DWM would draw caption buttons. A bare
    /// window has no caption and no DWM frame, so it keeps the system menu the taskbar also
    /// asks for; the menu itself never opens (WM_SYSCOMMAND SC_KEYMENU / SC_MOUSEMENU).
    /// WS_THICKFRAME stays: the system resize loop (SC_SIZE) refuses windows without it.
    fn masked(st: u32, bare: bool) -> u32 {
        let st = (st & !wm::WS_MAXIMIZEBOX) | wm::WS_MINIMIZEBOX;
        if bare {
            (st & !wm::WS_CAPTION) | wm::WS_SYSMENU
        } else {
            st & !wm::WS_SYSMENU
        }
    }

    // ------------------------------------------------------------ live resize
    //
    // WM_SIZING applies crate::sizing to every step of an edge drag: the full window's
    // minimum, the mini clock's minimum and aspect range, and the switch between the two.
    // A switch happens in place (the edges not being dragged stay put) and the drag carries
    // on from the new edge: later proposals are shifted by the jump, so the edge keeps
    // following the mouse's movement instead of snapping back to where the cursor is.

    /// mode and shadow margin (logical px, f32 bits) the app is in
    static SIZE_MINI: AtomicBool = AtomicBool::new(false);
    static SIZE_PAD: AtomicU32 = AtomicU32::new(0);
    /// mode a drag switched to that the app has not picked up yet: -1 none, 0 full, 1 mini
    static SIZE_FLIP: AtomicI32 = AtomicI32::new(-1);
    /// the system's move/size loop running now is a resize (it has sent WM_SIZING)
    static SIZING_NOW: AtomicBool = AtomicBool::new(false);

    struct Drag {
        /// added to the system's proposed edges (physical l, t, r, b)
        shift: [i32; 4],
        flipped: bool,
        /// the window's own DPI scale: logical rules × scale = physical edges
        scale: f32,
    }
    static DRAG: Mutex<Drag> = Mutex::new(Drag { shift: [0; 4], flipped: false, scale: 1.0 });

    /// The mode and mini shadow margin live resizing works with.
    pub fn set_size_rules(_hwnd: isize, mini: bool, pad: f32) {
        SIZE_MINI.store(mini, Ordering::Relaxed);
        SIZE_PAD.store(pad.to_bits(), Ordering::Relaxed);
    }

    /// An edge resize of the main window is in progress (as opposed to a move).
    pub fn live_sizing() -> bool {
        SIZING_NOW.load(Ordering::Relaxed)
    }

    /// The mode an edge drag switched the window to, once.
    pub fn take_size_flip() -> Option<bool> {
        match SIZE_FLIP.swap(-1, Ordering::Relaxed) {
            -1 => None,
            v => Some(v == 1),
        }
    }

    unsafe fn drag_begin(hwnd: HWND) {
        SIZING_NOW.store(false, Ordering::Relaxed);
        if let Ok(mut d) = DRAG.lock() {
            *d = Drag {
                shift: [0; 4],
                flipped: false,
                scale: windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96) as f32 / 96.0,
            };
        }
    }

    unsafe fn drag_step(edge: u32, rc: &mut RECT) {
        use crate::sizing;
        let e = sizing::Edges::from_wmsz(edge);
        SIZING_NOW.store(true, Ordering::Relaxed);
        let Ok(mut d) = DRAG.lock() else { return };
        let mini = match SIZE_FLIP.load(Ordering::Relaxed) {
            -1 => SIZE_MINI.load(Ordering::Relaxed),
            v => v == 1,
        };
        let pad = f32::from_bits(SIZE_PAD.load(Ordering::Relaxed));
        let sh = d.shift;
        let p = [
            rc.left + if e.l { sh[0] } else { 0 },
            rc.top + if e.t { sh[1] } else { 0 },
            rc.right + if e.r { sh[2] } else { 0 },
            rc.bottom + if e.b { sh[3] } else { 0 },
        ];
        let s = d.scale;
        let size = egui::vec2((p[2] - p[0]) as f32 / s, (p[3] - p[1]) as f32 / s);
        let (out, now_mini) = sizing::live(mini, d.flipped, size, e, pad);
        let o = sizing::anchor(p, e, (out.x * s).round() as i32, (out.y * s).round() as i32);
        if now_mini != mini {
            SIZE_FLIP.store(now_mini as i32, Ordering::Relaxed);
            d.flipped = true;
            let dragged = [e.l, e.t, e.r, e.b];
            for i in 0..4 {
                if dragged[i] {
                    d.shift[i] += o[i] - p[i];
                }
            }
        }
        (rc.left, rc.top, rc.right, rc.bottom) = (o[0], o[1], o[2], o[3]);
    }

    // ------------------------------------------------------------ taskbar button
    //
    // The shell minimizes the foreground window itself (WM_SYSCOMMAND SC_MINIMIZE, given the
    // styles above). Any other click on our button only activates the window, so that case is
    // caught here: an activation (WA_ACTIVE) the shell made from a click on the taskbar, for a
    // window that was already on screen (not minimized, not just shown or restored, topmost or
    // at most half covered by the windows above it before the activation raised it) turns
    // into a minimize. The z-order before the raise is read at the raise's own
    // WM_WINDOWPOSCHANGING, which comes before WM_ACTIVATE.

    const WM_APP_MINIMIZE: u32 = wm::WM_APP + 0x51;
    /// activations until then come from a show/restore, not a taskbar toggle
    static QUIET_UNTIL: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    /// the main window is minimized (last WM_SIZE)
    static WAS_ICONIC: AtomicBool = AtomicBool::new(false);
    /// (when, window was minimized, window was mostly covered) just before the last raise
    static BEFORE_RAISE: Mutex<Option<(std::time::Instant, bool, bool)>> = Mutex::new(None);

    fn quiet_for(ms: u64) {
        if let Ok(mut q) = QUIET_UNTIL.lock() {
            *q = Some(std::time::Instant::now() + std::time::Duration::from_millis(ms));
        }
    }

    fn quiet() -> bool {
        QUIET_UNTIL.lock().ok().and_then(|q| *q).is_some_and(|t| std::time::Instant::now() < t)
    }

    /// The window (or the root of it) is the taskbar, on any monitor.
    fn is_taskbar(h: HWND) -> bool {
        if h.is_null() {
            return false;
        }
        unsafe {
            let root = wm::GetAncestor(h, wm::GA_ROOT);
            let mut buf = [0u16; 32];
            let n = wm::GetClassNameW(root, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
            let name = String::from_utf16_lossy(&buf[..n]);
            name == "Shell_TrayWnd" || name == "Shell_SecondaryTrayWnd"
        }
    }

    /// Shown by us (tray, second launch, menu): the next activation is not a taskbar toggle.
    pub fn taskbar_reset() {
        quiet_for(800);
    }

    fn cursor_on_taskbar() -> bool {
        let (x, y) = cursor_pos();
        is_taskbar(unsafe { wm::WindowFromPoint(POINT { x, y }) })
    }

    fn own_process(h: HWND) -> bool {
        let mut pid = 0u32;
        unsafe { wm::GetWindowThreadProcessId(h, &mut pid) };
        pid == unsafe { GetCurrentProcessId() }
    }

    /// The visible frame of a window (without the invisible resize borders).
    unsafe fn frame_rect(h: HWND) -> RECT {
        let mut r: RECT = std::mem::zeroed();
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut r as *mut _ as _, std::mem::size_of::<RECT>() as u32) < 0 {
            wm::GetWindowRect(h, &mut r);
        }
        r
    }

    /// More than half of the window's body lies under other apps' windows above it.
    unsafe fn mostly_covered(hwnd: HWND) -> bool {
        let (l, t, r, b) = window_rect(hwnd as isize);
        let i = INSET.load(Ordering::Relaxed);
        let (l, t, r, b) = if r - l > 4 * i && b - t > 4 * i { (l + i, t + i, r - i, b - i) } else { (l, t, r, b) };
        if r <= l || b <= t {
            return false;
        }
        let mut above = Vec::new();
        let mut h = wm::GetWindow(hwnd, wm::GW_HWNDPREV);
        let mut n = 0;
        while !h.is_null() && n < 400 {
            n += 1;
            let ex = wm::GetWindowLongPtrW(h, wm::GWL_EXSTYLE) as u32;
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut cloaked as *mut _ as _, 4);
            if wm::IsWindowVisible(h) != 0 && wm::IsIconic(h) == 0 && cloaked == 0 && ex & wm::WS_EX_TRANSPARENT == 0 && !is_taskbar(h) && !own_process(h) {
                let f = frame_rect(h);
                if f.right > l && f.left < r && f.bottom > t && f.top < b {
                    above.push(f);
                }
            }
            h = wm::GetWindow(h, wm::GW_HWNDPREV);
        }
        const N: i32 = 6;
        let mut hit = 0;
        for gy in 0..N {
            for gx in 0..N {
                let x = l + (r - l) * (2 * gx + 1) / (2 * N);
                let y = t + (b - t) * (2 * gy + 1) / (2 * N);
                if above.iter().any(|f| x >= f.left && x < f.right && y >= f.top && y < f.bottom) {
                    hit += 1;
                }
            }
        }
        hit * 2 > N * N
    }

    /// The window counts as on screen: topmost, or not mostly covered.
    unsafe fn on_screen(hwnd: HWND) -> bool {
        let ex = wm::GetWindowLongPtrW(hwnd, wm::GWL_EXSTYLE) as u32;
        ex & wm::WS_EX_TOPMOST != 0 || !mostly_covered(hwnd)
    }

    /// WM_ACTIVATE (WA_ACTIVE, not minimized): came from a click on our taskbar button while
    /// the window was on screen.
    unsafe fn taskbar_toggle(hwnd: HWND, prev: HWND) -> bool {
        if quiet() || wm::IsIconic(hwnd) != 0 || !cursor_on_taskbar() {
            return false;
        }
        // our own popup closing, or another app's window that a taskbar click just minimized
        // handing the activation on
        if !prev.is_null() && (own_process(prev) || wm::IsIconic(prev) != 0) {
            return false;
        }
        let recent = BEFORE_RAISE.lock().ok().and_then(|g| *g).filter(|s| s.0.elapsed() < std::time::Duration::from_millis(400));
        match recent {
            Some((_, iconic, covered)) => !iconic && !covered,
            // no raise: it already was the top of its band
            None => on_screen(hwnd),
        }
    }

    // ------------------------------------------------------------ floating mini clock
    //
    // The mini clock stays on screen through the shell's "show the desktop" actions: Win+D and
    // the taskbar corner, Win+M and minimize all, Aero Shake. The shell minimizes windows for
    // these, and Show Desktop also raises the desktop window above every window that is not
    // topmost. A minimize of the mini clock this process did not start is undone at once,
    // without activation (at most a few times in a row, so nothing can loop). While the
    // raised desktop is in front, the clock sits in the topmost band; once another window
    // takes the foreground it goes back below that window. Minimizing from the taskbar button
    // and our own paths still work: they mark the minimize as ours first (SELF_MIN).

    const WM_APP_UNMIN: u32 = wm::WM_APP + 0x52;
    const DESK_TIMER: usize = 0x5D17;
    /// a minimize until then is ours (taskbar button, WM_APP_MINIMIZE)
    static SELF_MIN: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    /// the clock is pinned on top by the user
    static PINNED: AtomicBool = AtomicBool::new(false);
    /// the clock is in the topmost band only because the desktop is shown
    static LIFTED: AtomicBool = AtomicBool::new(false);
    /// recent undone minimizes: (first of the run, count)
    static UNMINS: Mutex<Option<(std::time::Instant, u32)>> = Mutex::new(None);
    /// the desktop became the foreground window at
    static DESK_SINCE: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    static HOOK: AtomicIsize = AtomicIsize::new(0);

    /// The user's pin: a pinned clock is topmost anyway and is never lowered here.
    pub fn set_pinned(on: bool) {
        PINNED.store(on, Ordering::Relaxed);
    }

    /// The clock is topmost for the shown desktop, not by the user's pin.
    pub fn lifted() -> bool {
        LIFTED.load(Ordering::Relaxed)
    }

    fn allow_min() {
        if let Ok(mut g) = SELF_MIN.lock() {
            *g = Some(std::time::Instant::now() + std::time::Duration::from_millis(1500));
        }
    }

    fn take_min() -> bool {
        SELF_MIN.lock().ok().and_then(|mut g| g.take()).is_some_and(|t| std::time::Instant::now() < t)
    }

    /// One more undo of a foreign minimize is allowed (four within three seconds).
    fn may_unmin() -> bool {
        let Ok(mut g) = UNMINS.lock() else { return false };
        let now = std::time::Instant::now();
        match *g {
            Some((t0, n)) if now.duration_since(t0) < std::time::Duration::from_secs(3) => {
                *g = Some((t0, n + 1));
                n < 4
            }
            _ => {
                *g = Some((now, 1));
                true
            }
        }
    }

    fn win_key() -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        unsafe { GetAsyncKeyState(VK_LWIN as i32) < 0 || GetAsyncKeyState(VK_RWIN as i32) < 0 }
    }

    /// The pointer is on the taskbar, away from the Show Desktop strip at its far end.
    unsafe fn on_taskbar_button() -> bool {
        let (x, y) = cursor_pos();
        let h = wm::WindowFromPoint(POINT { x, y });
        if !is_taskbar(h) {
            return false;
        }
        let root = wm::GetAncestor(h, wm::GA_ROOT);
        let mut r: RECT = std::mem::zeroed();
        wm::GetWindowRect(root, &mut r);
        let edge = 16 * windows_sys::Win32::UI::HiDpi::GetDpiForWindow(root).max(96) as i32 / 96;
        if r.right - r.left >= r.bottom - r.top {
            let rtl = wm::GetWindowLongPtrW(root, wm::GWL_EXSTYLE) as u32 & wm::WS_EX_LAYOUTRTL != 0;
            if rtl {
                x > r.left + edge
            } else {
                x < r.right - edge
            }
        } else {
            y < r.bottom - edge
        }
    }

    fn class_of(h: HWND) -> String {
        let mut buf = [0u16; 32];
        let n = unsafe { wm::GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32) }.max(0) as usize;
        String::from_utf16_lossy(&buf[..n])
    }

    fn is_desktop(h: HWND) -> bool {
        !h.is_null() && matches!(class_of(h).as_str(), "Progman" | "WorkerW")
    }

    /// The top-level window that holds the desktop icons: a WorkerW, or Progman itself.
    unsafe fn icons_host() -> HWND {
        let (worker, view) = (wide("WorkerW"), wide("SHELLDLL_DefView"));
        let mut w: HWND = std::ptr::null_mut();
        loop {
            w = wm::FindWindowExW(std::ptr::null_mut(), w, worker.as_ptr(), std::ptr::null());
            if w.is_null() {
                break;
            }
            if !wm::FindWindowExW(w, std::ptr::null_mut(), view.as_ptr(), std::ptr::null()).is_null() {
                return w;
            }
        }
        wm::GetShellWindow()
    }

    /// `a` lies above `b` in the window order.
    unsafe fn is_above(a: HWND, b: HWND) -> bool {
        let mut h = wm::GetWindow(b, wm::GW_HWNDPREV);
        let mut n = 0;
        while !h.is_null() && n < 2000 {
            if h == a {
                return true;
            }
            h = wm::GetWindow(h, wm::GW_HWNDPREV);
            n += 1;
        }
        false
    }

    const FLOAT_POS: u32 = wm::SWP_NOMOVE | wm::SWP_NOSIZE | wm::SWP_NOACTIVATE | wm::SWP_NOOWNERZORDER;

    /// Follow the desktop: lift the clock over a raised desktop in front, lower it after.
    /// The desktop is raised some time after it takes the foreground, so the order is looked
    /// at again on a timer for as long as it stays in front.
    unsafe fn desk_check(hwnd: HWND) {
        let fg = wm::GetForegroundWindow();
        let floating = sub_of(hwnd).is_some_and(|s| s.bare) && wm::IsWindowVisible(hwnd) != 0 && wm::IsIconic(hwnd) == 0 && !PINNED.load(Ordering::Relaxed);
        if is_desktop(fg) && floating {
            if !LIFTED.load(Ordering::Relaxed) {
                let host = icons_host();
                if !host.is_null() && is_above(host, hwnd) {
                    LIFTED.store(true, Ordering::Relaxed);
                    wm::SetWindowPos(hwnd, wm::HWND_TOPMOST, 0, 0, 0, 0, FLOAT_POS);
                }
            }
            let since = DESK_SINCE.lock().ok().map(|mut g| *g.get_or_insert_with(std::time::Instant::now));
            let early = since.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3));
            wm::SetTimer(hwnd, DESK_TIMER, if early { 150 } else { 1000 }, None);
            return;
        }
        wm::KillTimer(hwnd, DESK_TIMER);
        if let Ok(mut g) = DESK_SINCE.lock() {
            *g = None;
        }
        if LIFTED.swap(false, Ordering::Relaxed) && !PINNED.load(Ordering::Relaxed) {
            // back to the normal band, just below the window now in front
            wm::SetWindowPos(hwnd, wm::HWND_NOTOPMOST, 0, 0, 0, 0, FLOAT_POS);
            let normal = !fg.is_null() && fg != hwnd && !own_process(fg) && wm::GetWindowLongPtrW(fg, wm::GWL_EXSTYLE) as u32 & wm::WS_EX_TOPMOST == 0;
            if normal {
                wm::SetWindowPos(hwnd, fg, 0, 0, 0, 0, FLOAT_POS);
            }
        }
    }

    unsafe extern "system" fn on_foreground(_: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
        let m = MAIN.load(Ordering::Relaxed) as HWND;
        if !m.is_null() && wm::IsWindow(m) != 0 {
            desk_check(m);
        }
    }

    fn install_float() {
        if HOOK.load(Ordering::Relaxed) != 0 {
            return;
        }
        use windows_sys::Win32::UI::Accessibility::SetWinEventHook;
        let h = unsafe {
            SetWinEventHook(
                wm::EVENT_SYSTEM_FOREGROUND,
                wm::EVENT_SYSTEM_FOREGROUND,
                std::ptr::null_mut(),
                Some(on_foreground),
                0,
                0,
                wm::WINEVENT_OUTOFCONTEXT | wm::WINEVENT_SKIPOWNPROCESS,
            )
        };
        HOOK.store(h as isize, Ordering::Relaxed);
    }

    fn sub_of(hwnd: HWND) -> Option<Sub> {
        SUBS.lock().ok()?.iter().find(|s| s.hwnd == hwnd as isize).copied()
    }

    unsafe extern "system" fn frame_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let Some(sub) = sub_of(hwnd) else { return wm::DefWindowProcW(hwnd, msg, wp, lp) };
        let old: wm::WNDPROC = std::mem::transmute(sub.old);
        let main = hwnd as isize == MAIN.load(Ordering::Relaxed);
        match msg {
            wm::WM_STYLECHANGING if wp as i32 == wm::GWL_STYLE => {
                let ss = &mut *(lp as *mut wm::STYLESTRUCT);
                ss.styleNew = masked(ss.styleNew, sub.bare);
            }
            // client = the whole window: nothing non-client is left to paint
            wm::WM_NCCALCSIZE if wp != 0 => return 0,
            // activation must not repaint a (classic) caption
            wm::WM_NCACTIVATE => return wm::CallWindowProcW(old, hwnd, msg, wp, -1),
            wm::WM_NCPAINT if sub.bare => return 0,
            wm::WM_ERASEBKGND => return 1,
            // taskbar button (see above)
            wm::WM_WINDOWPOSCHANGING if main && lp != 0 => {
                let p = &*(lp as *const wm::WINDOWPOS);
                if p.flags & wm::SWP_NOZORDER == 0 && wm::GetForegroundWindow() != hwnd && wm::IsWindowVisible(hwnd) != 0 {
                    let iconic = wm::IsIconic(hwnd) != 0;
                    let covered = !iconic && !on_screen(hwnd);
                    if let Ok(mut g) = BEFORE_RAISE.lock() {
                        *g = Some((std::time::Instant::now(), iconic, covered));
                    }
                }
            }
            wm::WM_ACTIVATE if main => {
                let state = (wp & 0xFFFF) as u32;
                let minimized = (wp >> 16) & 0xFFFF != 0;
                if state == wm::WA_ACTIVE && !minimized && taskbar_toggle(hwnd, lp as HWND) {
                    wm::PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0);
                }
            }
            wm::WM_SHOWWINDOW if main && wp != 0 => quiet_for(600),
            wm::WM_SIZE if main => {
                let min = wp as u32 == wm::SIZE_MINIMIZED;
                if WAS_ICONIC.swap(min, Ordering::Relaxed) && !min {
                    // back from minimized
                    quiet_for(600);
                }
                // the mini clock: a minimize we did not start, nor the pointer on its taskbar
                // button, is undone (see above)
                let ours = || take_min() || (on_taskbar_button() && !win_key());
                if min && sub.bare && !ours() && may_unmin() {
                    wm::PostMessageW(hwnd, WM_APP_UNMIN, 0, 0);
                }
            }
            // the mini clock minimizes only from its taskbar button
            wm::WM_SYSCOMMAND if main && sub.bare && (wp as u32 & 0xFFF0) == wm::SC_MINIMIZE => {
                if !on_taskbar_button() || win_key() {
                    return 0;
                }
                allow_min();
            }
            WM_APP_UNMIN if main => {
                if sub.bare && wm::IsIconic(hwnd) != 0 {
                    wm::ShowWindow(hwnd, wm::SW_SHOWNOACTIVATE);
                }
                desk_check(hwnd);
                return 0;
            }
            wm::WM_TIMER if main && wp == DESK_TIMER => {
                desk_check(hwnd);
                return 0;
            }
            // no system menu, by key or mouse
            wm::WM_SYSCOMMAND if (wp as u32 & 0xFFF0) == wm::SC_KEYMENU || (wp as u32 & 0xFFF0) == wm::SC_MOUSEMENU => return 0,
            wm::WM_ENTERSIZEMOVE if main => drag_begin(hwnd),
            wm::WM_EXITSIZEMOVE if main => SIZING_NOW.store(false, Ordering::Relaxed),
            wm::WM_SIZING if main && lp != 0 => {
                drag_step(wp as u32, &mut *(lp as *mut RECT));
                return 1;
            }
            WM_APP_MINIMIZE if main => {
                allow_min();
                wm::ShowWindow(hwnd, wm::SW_MINIMIZE);
                return 0;
            }
            wm::WM_NCHITTEST if main => {
                let (x, y) = lp_xy(lp);
                let ht = edge_hit(hwnd as isize, x, y);
                if is_border(ht) {
                    return ht as LRESULT;
                }
                if ht == wm::HTNOWHERE {
                    // the shadow margin: let the mouse fall through
                    return wm::HTTRANSPARENT as LRESULT;
                }
            }
            // right button on the band: our menu, never the system's
            wm::WM_NCRBUTTONDOWN | wm::WM_NCRBUTTONDBLCLK if main && is_border(wp as u32) => return 0,
            wm::WM_NCRBUTTONUP if main && is_border(wp as u32) => {
                let (x, y) = lp_xy(lp);
                if let Some(f) = ON_MENU.lock().ok().as_ref().and_then(|g| g.as_ref()) {
                    f(x, y);
                }
                return 0;
            }
            // no maximize-to-full-height on a double-click of the band
            wm::WM_NCLBUTTONDBLCLK if main && is_border(wp as u32) => return 0,
            wm::WM_NCDESTROY => {
                if let Ok(mut v) = SUBS.lock() {
                    v.retain(|s| s.hwnd != hwnd as isize);
                }
                wm::SetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC, sub.old);
            }
            _ => {}
        }
        wm::CallWindowProcW(old, hwnd, msg, wp, lp)
    }

    /// Take over a window's frame (see above). `bare` windows (the mini clock) also lose the
    /// caption and DWM non-client rendering: no system frame, border or shadow.
    pub fn install_frame(hwnd: isize, bare: bool) {
        if hwnd == 0 || sub_of(hwnd as HWND).is_some() {
            return;
        }
        unsafe {
            let old = wm::GetWindowLongPtrW(hwnd as HWND, wm::GWLP_WNDPROC);
            SUBS.lock().unwrap().push(Sub { hwnd, old, bare });
            wm::SetWindowLongPtrW(hwnd as HWND, wm::GWLP_WNDPROC, frame_proc as *const () as usize as isize);
        }
        set_frame(hwnd, bare);
    }

    /// Switch a window between bare (mini clock) and framed (full window, keeps the caption
    /// style that Mica/Acrylic and the system shadow rely on). Cheap when nothing changes.
    pub fn set_frame(hwnd: isize, bare: bool) {
        if hwnd == 0 {
            return;
        }
        if let Ok(mut v) = SUBS.lock() {
            if let Some(s) = v.iter_mut().find(|s| s.hwnd == hwnd) {
                s.bare = bare;
            }
        }
        unsafe {
            let h = hwnd as HWND;
            let st = wm::GetWindowLongPtrW(h, wm::GWL_STYLE) as u32;
            let mut want = masked(st, bare);
            if !bare {
                want |= wm::WS_CAPTION;
            }
            if want != st {
                wm::SetWindowLongPtrW(h, wm::GWL_STYLE, want as isize);
                if bare {
                    set_nc_rendering(h, false);
                }
                // no minimize/restore animation on the mini clock (an undone minimize stays still)
                let off: i32 = bare as i32;
                DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED as u32, &off as *const _ as _, 4);
                wm::SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, wm::SWP_NOMOVE | wm::SWP_NOSIZE | wm::SWP_NOZORDER | wm::SWP_NOACTIVATE | wm::SWP_FRAMECHANGED);
            }
        }
    }

    /// macOS only: release a closed window's layers.
    pub fn forget_frame(_hwnd: isize) {}

    /// macOS only: which Spaces the window shows on.
    pub fn set_spaces(_hwnd: isize, _all: bool) {}

    /// The window is always-on-top right now.
    pub fn is_topmost(hwnd: isize) -> bool {
        unsafe { wm::GetWindowLongPtrW(hwnd as HWND, wm::GWL_EXSTYLE) & wm::WS_EX_TOPMOST as isize != 0 }
    }

    /// Pull a window back onto a screen when (almost) none of it is on one: a monitor was
    /// unplugged, the layout changed during sleep, or a saved rect is stale.
    pub fn ensure_onscreen(hwnd: isize) {
        use windows_sys::Win32::Graphics::Gdi::*;
        let (l, t, r, b) = window_rect(hwnd);
        if r <= l || b <= t {
            return;
        }
        let (wl, wt, wr, wb) = work_area_at((l + r) / 2, (t + b) / 2);
        let vis_w = r.min(wr) - l.max(wl);
        let vis_h = b.min(wb) - t.max(wt);
        let on = unsafe { !MonitorFromWindow(hwnd as HWND, MONITOR_DEFAULTTONULL).is_null() };
        if on && vis_w >= 40.min(r - l) && vis_h >= 24.min(b - t) {
            return;
        }
        let x = l.min(wr - (r - l)).max(wl);
        let y = t.min(wb - (b - t)).max(wt);
        unsafe {
            wm::SetWindowPos(hwnd as HWND, std::ptr::null_mut(), x, y, 0, 0, wm::SWP_NOSIZE | wm::SWP_NOZORDER | wm::SWP_NOACTIVATE);
        }
    }

    /// Seconds since the last keyboard or mouse input anywhere in the session.
    pub fn idle_secs() -> u64 {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if unsafe { GetLastInputInfo(&mut li) } == 0 {
            return 0;
        }
        // dwTime is the low 32 bits of the tick count; wrapping subtraction handles rollover
        let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() } as u32;
        (now.wrapping_sub(li.dwTime) / 1000) as u64
    }

    /// Any mouse button held right now.
    pub fn mouse_down() -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        unsafe { [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|k| GetAsyncKeyState(*k as i32) < 0) }
    }

    /// Bring a window to the front and give it focus (menus opened from the tray).
    pub fn force_foreground(hwnd: isize) {
        unsafe {
            wm::SetForegroundWindow(hwnd as HWND);
        }
    }

    /// The main window: frame handling plus `edge_hit` resizing. `on_menu` gets the screen
    /// point of a right-click on the band.
    pub fn install_hit_test(hwnd: isize, on_menu: impl Fn(i32, i32) + Send + 'static) {
        if hwnd == 0 {
            return;
        }
        *ON_MENU.lock().unwrap() = Some(Box::new(on_menu));
        MAIN.store(hwnd, Ordering::Relaxed);
        install_frame(hwnd, false);
        install_float();
    }

    /// True when the user's UI language is Chinese.
    pub fn system_zh() -> bool {
        let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        id & 0x3ff == 0x04
    }

    pub fn cursor_pos() -> (i32, i32) {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) };
        (p.x, p.y)
    }

    /// Screen rect (left, top, right, bottom) of the window.
    pub fn window_rect(hwnd: isize) -> (i32, i32, i32, i32) {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd as HWND, &mut r) };
        (r.left, r.top, r.right, r.bottom)
    }

    /// Work area (no taskbar) of the monitor holding this point.
    pub fn work_area_at(x: i32, y: i32) -> (i32, i32, i32, i32) {
        use windows_sys::Win32::Graphics::Gdi::*;
        unsafe {
            let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(m, &mut mi);
            let r = mi.rcWork;
            (r.left, r.top, r.right, r.bottom)
        }
    }

    /// The monitor holding this point (or the nearest one).
    pub fn monitor_at(x: i32, y: i32) -> super::Monitor {
        use windows_sys::Win32::Graphics::Gdi::*;
        unsafe {
            let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(m, &mut mi);
            let (mut dx, mut dy) = (96u32, 96u32);
            if windows_sys::Win32::UI::HiDpi::GetDpiForMonitor(m, windows_sys::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut dx, &mut dy) < 0 {
                dx = 96;
            }
            let (r, w) = (mi.rcMonitor, mi.rcWork);
            super::Monitor { rect: (r.left, r.top, r.right, r.bottom), work: (w.left, w.top, w.right, w.bottom), scale: dx.max(48) as f64 / 96.0 }
        }
    }

    /// Mean linear luminance (0..1) of what is on screen in a thin ring just outside the
    /// window: the best guess of what shows through a translucent mini clock. None when no
    /// part of the ring is on a screen.
    pub fn backdrop_luma(hwnd: isize) -> Option<f32> {
        use windows_sys::Win32::Graphics::Gdi::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        const GAP: i32 = 2;
        const RING: i32 = 4;
        let (l, t, r, b) = window_rect(hwnd);
        if r <= l || b <= t {
            return None;
        }
        unsafe {
            let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            let (vr, vb) = (vx + GetSystemMetrics(SM_CXVIRTUALSCREEN), vy + GetSystemMetrics(SM_CYVIRTUALSCREEN));
            let o = GAP + RING;
            let (cl, ct, cr, cb) = ((l - o).max(vx), (t - o).max(vy), (r + o).min(vr), (b + o).min(vb));
            let (w, h) = (cr - cl, cb - ct);
            if w <= 0 || h <= 0 {
                return None;
            }
            let screen = GetDC(std::ptr::null_mut());
            let mem = CreateCompatibleDC(screen);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB as u32;
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            let mut out = None;
            if !bmp.is_null() && !bits.is_null() {
                let old = SelectObject(mem, bmp as _);
                if BitBlt(mem, 0, 0, w, h, screen, cl, ct, SRCCOPY) != 0 {
                    let px = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
                    let lin = |c: u32| {
                        let v = (c & 0xFF) as f32 / 255.0;
                        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
                    };
                    let (mut sum, mut n) = (0.0f32, 0u32);
                    for y in (0..h).step_by(2) {
                        let sy = ct + y;
                        for x in (0..w).step_by(2) {
                            let sx = cl + x;
                            // only the ring: outside the window, within reach of its edge
                            let inside = sx >= l - GAP && sx < r + GAP && sy >= t - GAP && sy < b + GAP;
                            if inside {
                                continue;
                            }
                            let c = px[(y * w + x) as usize];
                            sum += 0.2126 * lin(c >> 16) + 0.7152 * lin(c >> 8) + 0.0722 * lin(c);
                            n += 1;
                        }
                    }
                    if n > 0 {
                        out = Some(sum / n as f32);
                    }
                }
                SelectObject(mem, old);
                DeleteObject(bmp as _);
            }
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
            out
        }
    }

    /// Hand idle memory back to the OS: coalesce free heap blocks, then drop the working set.
    pub fn trim_memory() {
        unsafe {
            windows_sys::Win32::System::Memory::HeapCompact(windows_sys::Win32::System::Memory::GetProcessHeap(), 0);
            SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }

    /// (private bytes, peak private bytes, working set) of this process.
    #[allow(dead_code)]
    pub fn memory_use() -> (usize, usize, usize) {
        use windows_sys::Win32::System::ProcessStatus::*;
        unsafe {
            let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
            c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb);
            (c.PrivateUsage, c.PeakPagefileUsage, c.WorkingSetSize)
        }
    }

    pub fn data_dir() -> Option<std::path::PathBuf> {
        std::env::var_os("APPDATA").map(|d| std::path::PathBuf::from(d).join("SlipTime"))
    }

    pub fn hwnd_of(w: &impl HasWindowHandle) -> isize {
        match w.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => 0,
        }
    }

    /// Returns true when a translucent backdrop is active.
    /// kind: 1 = none (the mini clock: it paints its own background and its own light shadow,
    /// so non-client rendering is switched off: no system frame, shadow, border or corner
    /// clipping), 2 = Mica, 3 = Acrylic (these need the extended frame and DWM rendering,
    /// which brings the standard window shadow with it).
    pub fn apply_backdrop(hwnd: isize, dark: bool, kind: i32) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        if hwnd == 0 {
            return false;
        }
        let h = hwnd as HWND;
        let bare = kind == 1;
        unsafe {
            set_nc_rendering(h, !bare);
            let d: i32 = dark as i32;
            DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &d as *const _ as _, 4);
            let m = if bare { 0 } else { -1 };
            let margins = windows_sys::Win32::UI::Controls::MARGINS {
                cxLeftWidth: m,
                cxRightWidth: m,
                cyTopHeight: m,
                cyBottomHeight: m,
            };
            DwmExtendFrameIntoClientArea(h, &margins);
            let round: i32 = if bare { DWMWCP_DONOTROUND } else { DWMWCP_ROUND };
            DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &round as *const _ as _, 4);
            let border: u32 = if bare { DWMWA_COLOR_NONE } else { DWMWA_COLOR_DEFAULT };
            DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR as u32, &border as *const _ as _, 4);
            let hr = DwmSetWindowAttribute(h, DWMWA_SYSTEMBACKDROP_TYPE as u32, &kind as *const _ as _, 4);
            // DWM only re-evaluates the frame (and with it the shadow) on a frame change
            SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            hr >= 0 && build() >= 22621 && !bare
        }
    }

    fn build() -> u32 {
        // CurrentBuildNumber from the registry (GetVersionEx lies without a manifest)
        read_reg_sz(
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
            "CurrentBuildNumber",
        )
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
    }

    fn read_reg_sz(root: HKEY, path: &str, name: &str) -> Option<String> {
        unsafe {
            let mut buf = [0u16; 512];
            let mut len = (buf.len() * 2) as u32;
            let p = wide(path);
            let n = wide(name);
            let r = RegGetValueW(root, p.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as _, &mut len);
            if r != 0 {
                return None;
            }
            let chars = (len as usize / 2).saturating_sub(1);
            Some(String::from_utf16_lossy(&buf[..chars]))
        }
    }

    pub fn accent() -> Option<[u8; 3]> {
        unsafe {
            let mut v: u32 = 0;
            let mut len = 4u32;
            let p = wide("Software\\Microsoft\\Windows\\DWM");
            let n = wide("AccentColor");
            let r = RegGetValueW(HKEY_CURRENT_USER, p.as_ptr(), n.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), &mut v as *mut _ as _, &mut len);
            if r == 0 {
                // stored as 0xAABBGGRR
                return Some([(v & 0xFF) as u8, ((v >> 8) & 0xFF) as u8, ((v >> 16) & 0xFF) as u8]);
            }
            let mut c: u32 = 0;
            let mut opaque: windows_sys::core::BOOL = 0;
            if DwmGetColorizationColor(&mut c, &mut opaque) >= 0 {
                return Some([((c >> 16) & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, (c & 0xFF) as u8]);
            }
            None
        }
    }

    /// Ok(handle) when we are the first instance; Err(()) after poking the running one.
    pub fn single_instance() -> Result<isize, ()> {
        unsafe {
            let name = wide("Local\\SlipTime.Show.v1");
            let h = CreateEventW(std::ptr::null(), 0, 0, name.as_ptr());
            if GetLastError() == ERROR_ALREADY_EXISTS {
                SetEvent(h);
                CloseHandle(h);
                return Err(());
            }
            Ok(h as isize)
        }
    }

    pub fn wait_show(handle: isize) -> bool {
        unsafe { WaitForSingleObject(handle as HANDLE, INFINITE) == WAIT_OBJECT_0 }
    }

    /// Started by an update: wait (up to `max`) until the instance that started us is gone.
    pub fn wait_previous_exit(max: std::time::Duration) {
        let name = wide("Local\\SlipTime.Show.v1");
        let until = std::time::Instant::now() + max;
        while std::time::Instant::now() < until {
            let h = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) };
            if h.is_null() {
                return;
            }
            unsafe { CloseHandle(h) };
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// Gentle taskbar flash until the window is focused (does not steal focus).
    pub fn flash(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        unsafe {
            let fi = FLASHWINFO {
                cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                hwnd: hwnd as HWND,
                dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
                uCount: 3,
                dwTimeout: 0,
            };
            FlashWindowEx(&fi);
        }
    }

    /// Windows 11 keeps each tray icon's "show in the taskbar corner" choice under
    /// HKCU\Control Panel\NotifyIconSettings\<id> (ExecutablePath, IsPromoted); the entry
    /// appears a moment after the icon is added. Find ours and promote it. Blocks up to
    /// ~10 s (call it off the UI thread). True once handled; Windows 10 (no such key: no
    /// supported way) counts as handled too.
    pub fn promote_tray() -> bool {
        let Ok(exe) = std::env::current_exe() else { return false };
        let exe = exe.to_string_lossy().to_lowercase();
        let parent = wide("Control Panel\\NotifyIconSettings");
        for _ in 0..20 {
            unsafe {
                let mut root: HKEY = std::ptr::null_mut();
                if RegOpenKeyExW(HKEY_CURRENT_USER, parent.as_ptr(), 0, KEY_READ, &mut root) != 0 {
                    return true;
                }
                let mut found = None;
                let mut i = 0;
                loop {
                    let mut name = [0u16; 64];
                    let mut n = name.len() as u32;
                    if RegEnumKeyExW(root, i, name.as_mut_ptr(), &mut n, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
                        break;
                    }
                    i += 1;
                    let mut k: HKEY = std::ptr::null_mut();
                    if RegOpenKeyExW(root, name.as_ptr(), 0, KEY_READ | KEY_SET_VALUE, &mut k) != 0 {
                        continue;
                    }
                    let mut buf = [0u16; 520];
                    let mut len = (buf.len() * 2) as u32;
                    let v = wide("ExecutablePath");
                    let mut ty = 0u32;
                    let ok = RegQueryValueExW(k, v.as_ptr(), std::ptr::null(), &mut ty, buf.as_mut_ptr() as _, &mut len) == 0 && ty == REG_SZ;
                    let path = if ok { String::from_utf16_lossy(&buf[..(len as usize / 2)]).trim_end_matches('\0').to_lowercase() } else { String::new() };
                    // paths under known folders are stored as "{folder-guid}\rest"
                    let hit = !path.is_empty()
                        && match path.strip_prefix('{').and_then(|p| p.split_once('}')) {
                            Some((_, rest)) => exe.ends_with(rest),
                            None => path == exe,
                        };
                    if hit {
                        found = Some(k);
                        break;
                    }
                    RegCloseKey(k);
                }
                RegCloseKey(root);
                if let Some(k) = found {
                    let v = wide("IsPromoted");
                    let mut cur = 0u32;
                    let mut len = 4u32;
                    let mut ty = 0u32;
                    let shown = RegQueryValueExW(k, v.as_ptr(), std::ptr::null(), &mut ty, &mut cur as *mut u32 as _, &mut len) == 0 && cur == 1;
                    if !shown {
                        let one = 1u32;
                        RegSetValueExW(k, v.as_ptr(), 0, REG_DWORD, &one as *const u32 as _, 4);
                    }
                    RegCloseKey(k);
                    return true;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        false
    }

    const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const VALUE: &str = "SlipTime";

    pub fn autostart_enabled() -> bool {
        read_reg_sz(HKEY_CURRENT_USER, RUN, VALUE).is_some()
    }

    /// The exe moved or was replaced at another path: point the Run entry at this copy.
    pub fn refresh_autostart() {
        if let (Some(cur), Ok(exe)) = (read_reg_sz(HKEY_CURRENT_USER, RUN, VALUE), std::env::current_exe()) {
            if cur != format!("\"{}\" --tray", exe.display()) {
                set_autostart(true);
            }
        }
    }

    pub fn set_autostart(on: bool) {
        unsafe {
            let p = wide(RUN);
            let n = wide(VALUE);
            let mut key: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, p.as_ptr(), 0, KEY_SET_VALUE, &mut key) != 0 {
                return;
            }
            if on {
                if let Ok(exe) = std::env::current_exe() {
                    let cmd = wide(&format!("\"{}\" --tray", exe.display()));
                    RegSetValueExW(key, n.as_ptr(), 0, REG_SZ, cmd.as_ptr() as _, (cmd.len() * 2) as u32);
                }
            } else {
                RegDeleteValueW(key, n.as_ptr());
            }
            RegCloseKey(key);
        }
    }
}

#[cfg(target_os = "macos")]
#[path = "platform_mac.rs"]
mod imp;

#[cfg(not(any(windows, target_os = "macos")))]
#[allow(dead_code)]
mod imp {
    pub fn present(_h: isize, _w: usize, _hh: usize, _b: &[u32]) {}
    pub fn install_frame(_h: isize, _bare: bool) {}
    pub fn set_frame(_h: isize, _bare: bool) {}
    pub fn set_hit_inset(_px: i32) {}
    pub fn set_layer(_h: isize, _on: bool, _a: u8) {}
    pub fn system_zh() -> bool {
        true
    }
    pub fn cursor_pos() -> (i32, i32) {
        (0, 0)
    }
    pub fn window_rect(_h: isize) -> (i32, i32, i32, i32) {
        (0, 0, 0, 0)
    }
    pub fn work_area_at(_x: i32, _y: i32) -> (i32, i32, i32, i32) {
        (0, 0, 1920, 1080)
    }
    pub fn monitor_at(_x: i32, _y: i32) -> super::Monitor {
        super::Monitor { rect: (0, 0, 1920, 1080), work: (0, 0, 1920, 1080), scale: 1.0 }
    }
    pub fn taskbar_reset() {}
    pub fn set_pinned(_on: bool) {}
    pub fn lifted() -> bool {
        false
    }
    pub fn set_spaces(_h: isize, _all: bool) {}
    pub fn forget_frame(_h: isize) {}
    pub fn trim_memory() {}
    pub fn backdrop_luma(_h: isize) -> Option<f32> {
        None
    }
    pub fn set_wide_band(_on: bool) {}
    pub fn edge_hit(_h: isize, _x: i32, _y: i32) -> u32 {
        super::HT_CLIENT
    }
    pub fn force_foreground(_h: isize) {}
    pub fn is_topmost(_h: isize) -> bool {
        false
    }
    pub fn ensure_onscreen(_h: isize) {}
    pub fn mouse_down() -> bool {
        false
    }
    pub fn idle_secs() -> u64 {
        0
    }
    pub fn install_hit_test(_h: isize, _f: impl Fn(i32, i32) + Send + 'static) {}
    pub fn set_size_rules(_h: isize, _mini: bool, _pad: f32) {}
    pub fn take_size_flip() -> Option<bool> {
        None
    }
    pub fn live_sizing() -> bool {
        false
    }
    #[allow(dead_code)]
    pub fn memory_use() -> (usize, usize, usize) {
        (0, 0, 0)
    }
    pub fn data_dir() -> Option<std::path::PathBuf> {
        None
    }
    pub fn hwnd_of<T>(_w: &T) -> isize {
        0
    }
    pub fn apply_backdrop(_h: isize, _dark: bool, _kind: i32) -> bool {
        false
    }
    pub fn accent() -> Option<[u8; 3]> {
        None
    }
    pub fn single_instance() -> Result<isize, ()> {
        Ok(0)
    }
    pub fn wait_show(_h: isize) -> bool {
        std::thread::park();
        false
    }
    pub fn wait_previous_exit(_max: std::time::Duration) {}
    pub fn promote_tray() -> bool {
        true
    }
    pub fn flash(_h: isize) {}
    pub fn autostart_enabled() -> bool {
        false
    }
    pub fn set_autostart(_on: bool) {}
    pub fn refresh_autostart() {}
}

pub use imp::*;
