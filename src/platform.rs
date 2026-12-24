//! Thin Windows glue: Mica backdrop, accent colour, single instance, autostart.
//! Every function has a harmless fallback on other platforms so the UI code stays clean.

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

    /// Without WS_SYSMENU, DWM stops drawing its own caption buttons under our client area.
    pub fn strip_caption(hwnd: isize) {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        if hwnd == 0 {
            return;
        }
        unsafe {
            let h = hwnd as HWND;
            let st = GetWindowLongPtrW(h, GWL_STYLE);
            let want = st & !((WS_SYSMENU | WS_MAXIMIZEBOX) as isize);
            if want != st {
                SetWindowLongPtrW(h, GWL_STYLE, want);
                SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            }
        }
    }

    /// `passthrough`: clicks go to whatever is under the window.
    /// `alpha` < 255 fades the whole window (backdrop included).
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
            if want != ex {
                SetWindowLongPtrW(h, GWL_EXSTYLE, want);
            }
            if layered {
                SetLayeredWindowAttributes(h, 0, alpha, LWA_ALPHA);
            }
        }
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

    /// Hand idle pages back to the OS (used while hidden in the tray).
    pub fn trim_memory() {
        unsafe {
            SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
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
    /// kind: 1 = none (we paint), 2 = Mica, 3 = Acrylic.
    /// `shadow` only matters for kind 1: the system shadow comes with the extended frame,
    /// so without it the window floats bare (backdrops need the frame and keep their shadow).
    pub fn apply_backdrop(hwnd: isize, dark: bool, kind: i32, shadow: bool) -> bool {
        if hwnd == 0 {
            return false;
        }
        let h = hwnd as HWND;
        unsafe {
            let d: i32 = dark as i32;
            DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &d as *const _ as _, 4);
            // Windows 11 22H2+: system backdrop "main window" (Mica)
            let m = if kind == 1 && !shadow { 0 } else { -1 };
            let margins = windows_sys::Win32::UI::Controls::MARGINS {
                cxLeftWidth: m,
                cxRightWidth: m,
                cyTopHeight: m,
                cyBottomHeight: m,
            };
            DwmExtendFrameIntoClientArea(h, &margins);
            let round: i32 = DWMWCP_ROUND;
            DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &round as *const _ as _, 4);
            
            let hr = DwmSetWindowAttribute(h, DWMWA_SYSTEMBACKDROP_TYPE as u32, &kind as *const _ as _, 4);
            hr >= 0 && build() >= 22621 && kind != 1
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
    pub fn strip_caption(_h: isize) {}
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
    pub fn data_dir() -> Option<std::path::PathBuf> {
        None
    }
    pub fn hwnd_of<T>(_w: &T) -> isize {
        0
    }
    pub fn apply_backdrop(_h: isize, _dark: bool, _kind: i32, _shadow: bool) -> bool {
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
}

pub use imp::*;
