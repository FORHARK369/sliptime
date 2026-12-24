//! Thin Windows glue: Mica backdrop, accent colour, single instance, autostart.
//! Every function has a harmless fallback on other platforms so the UI code stays clean.

/// Hit-test codes shared with the app (WM_NCHITTEST values).
pub const HT_NOWHERE: u32 = 0;
pub const HT_CLIENT: u32 = 1;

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

    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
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

    /// Click-through mode widens the band (it is all that still catches the mouse).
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
        if x < l || x >= r || y < t || y >= b {
            return wm::HTNOWHERE;
        }
        let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd as HWND) }.max(96) as f32 / 96.0;
        let wide = WIDE_BAND.load(Ordering::Relaxed);
        let (edge, corner) = if wide { (crate::chrome::BAND, crate::chrome::BAND + 6.0) } else { (crate::chrome::EDGE, crate::chrome::CORNER) };
        let (w, h) = (r - l, b - t);
        // a tiny window keeps a usable middle
        let e = ((edge * dpi).round() as i32).min(h / 4).min(w / 4).max(1);
        let c = ((corner * dpi).round() as i32).min(w / 3).min(h / 3).max(e);
        let (on_l, on_r, on_t, on_b) = (x < l + e, x >= r - e, y < t + e, y >= b - e);
        let (near_l, near_r, near_t, near_b) = (x < l + c, x >= r - c, y < t + c, y >= b - c);
        if (on_t && near_l) || (on_l && near_t) {
            wm::HTTOPLEFT
        } else if (on_t && near_r) || (on_r && near_t) {
            wm::HTTOPRIGHT
        } else if (on_b && near_l) || (on_l && near_b) {
            wm::HTBOTTOMLEFT
        } else if (on_b && near_r) || (on_r && near_b) {
            wm::HTBOTTOMRIGHT
        } else if on_l {
            wm::HTLEFT
        } else if on_r {
            wm::HTRIGHT
        } else if on_t {
            wm::HTTOP
        } else if on_b {
            wm::HTBOTTOM
        } else {
            wm::HTCLIENT
        }
    }

    fn is_border(ht: u32) -> bool {
        (wm::HTLEFT..=wm::HTBOTTOMRIGHT).contains(&ht)
    }

    fn lp_xy(lp: LPARAM) -> (i32, i32) {
        ((lp & 0xFFFF) as u16 as i16 as i32, ((lp >> 16) & 0xFFFF) as u16 as i16 as i32)
    }

    /// The style a window of ours may have: never a system menu (it brings DWM caption
    /// buttons), never a maximize box; a bare window also has no caption and no minimize box.
    /// WS_THICKFRAME stays: the system resize loop (SC_SIZE) refuses windows without it.
    fn masked(st: u32, bare: bool) -> u32 {
        let mut st = st & !(wm::WS_SYSMENU | wm::WS_MAXIMIZEBOX);
        if bare {
            st &= !(wm::WS_CAPTION | wm::WS_MINIMIZEBOX);
        }
        st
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
                wm::SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, wm::SWP_NOMOVE | wm::SWP_NOSIZE | wm::SWP_NOZORDER | wm::SWP_NOACTIVATE | wm::SWP_FRAMECHANGED);
            }
        }
    }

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

#[cfg(not(windows))]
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
    pub fn install_hit_test(_h: isize, _f: impl Fn(i32, i32) + Send + 'static) {}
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
    pub fn flash(_h: isize) {}
    pub fn autostart_enabled() -> bool {
        false
    }
    pub fn set_autostart(_on: bool) {}
    pub fn refresh_autostart() {}
}

pub use imp::*;
