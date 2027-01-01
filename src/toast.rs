//! A tiny native toast: bottom-right, topmost, never takes focus, clicks pass through it,
//! fades in, stays ~3 s, fades out. Runs on its own thread with its own message loop.

#[derive(Clone)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Toast {
    pub title: String,
    pub body: String,
    pub accent: [u8; 3],
    pub dark: bool,
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn show(_t: Toast) {}

#[cfg(not(target_os = "macos"))]
#[allow(dead_code)]
pub fn init() {}

#[cfg(target_os = "macos")]
pub use mac::{init, show};

/// macOS: a regular user notification (Notification Centre banner), shown even while the app
/// is in front. Needs the app bundle (an identifier); run bare, it stays silent.
#[cfg(target_os = "macos")]
mod mac {
    use super::Toast;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, AnyThread};
    use objc2_foundation::{NSBundle, NSObject, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationPresentationOptions, UNNotificationRequest,
        UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "SlipTimeNotes"]
        struct Notes;

        unsafe impl NSObjectProtocol for Notes {}

        unsafe impl UNUserNotificationCenterDelegate for Notes {
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(&self, _c: &UNUserNotificationCenter, _n: &UNNotification, done: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>) {
                done.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List,));
            }
        }
    );

    fn bundled() -> bool {
        NSBundle::mainBundle().bundleIdentifier().is_some()
    }

    /// Ask for permission once and take over foreground presentation.
    pub fn init() {
        if !bundled() {
            return;
        }
        let c = UNUserNotificationCenter::currentNotificationCenter();
        let d: Retained<Notes> = unsafe { msg_send![Notes::alloc(), init] };
        c.setDelegate(Some(ProtocolObject::from_ref(&*d)));
        // the centre holds its delegate weakly
        std::mem::forget(d);
        let done = block2::RcBlock::new(|_ok: objc2::runtime::Bool, _e: *mut objc2_foundation::NSError| {});
        c.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert, &done);
    }

    pub fn show(t: Toast) {
        if !bundled() {
            return;
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&t.title));
        content.setBody(&NSString::from_str(&t.body));
        let id = NSString::from_str(&format!("sliptime-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())));
        let req = UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
        UNUserNotificationCenter::currentNotificationCenter().addNotificationRequest_withCompletionHandler(&req, None);
    }
}

#[cfg(windows)]
pub fn show(t: Toast) {
    std::thread::spawn(move || unsafe { imp::run(t) });
}

#[cfg(windows)]
mod imp {
    use super::Toast;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Graphics::Dwm::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const FADE_IN: f32 = 0.18;
    const HOLD: f32 = 3.0;
    const FADE_OUT: f32 = 0.45;
    const MAX_ALPHA: f32 = 245.0;

    struct State {
        t: Toast,
        start: Instant,
        scale: f32,
        y0: i32,
        x: i32,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        r as u32 | (g as u32) << 8 | (b as u32) << 16
    }

    pub unsafe fn run(t: Toast) {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide("SlipTimeToast");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc); // fails harmlessly if already registered

        let scale = GetDpiForSystem() as f32 / 96.0;
        let w = (316.0 * scale) as i32;
        let h = (68.0 * scale) as i32;
        let margin = (14.0 * scale) as i32;
        let mut work = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut _ as *mut _, 0);
        let x = work.right - w - margin;
        let y = work.bottom - h - margin;

        let state = Box::new(State { t, start: Instant::now(), scale, y0: y, x });
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
        let hwnd = CreateWindowExW(
            ex,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            x,
            y + (10.0 * scale) as i32,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            Box::into_raw(state) as *const _,
        );
        if hwnd.is_null() {
            return;
        }
        let pref: i32 = DWMWCP_ROUND;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &pref as *const _ as *const _,
            4,
        );
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(hwnd, 1, 15, None);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe fn state<'a>(hwnd: HWND) -> Option<&'a mut State> {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
        p.as_mut()
    }

    fn ease_out(x: f32) -> f32 {
        1.0 - (1.0 - x.clamp(0.0, 1.0)).powi(3)
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_NCCREATE => {
                let cs = &*(lp as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            WM_TIMER => {
                if let Some(s) = state(hwnd) {
                    let e = s.start.elapsed().as_secs_f32();
                    let (alpha, lift) = if e < FADE_IN {
                        let k = ease_out(e / FADE_IN);
                        (k, k)
                    } else if e < FADE_IN + HOLD {
                        (1.0, 1.0)
                    } else if e < FADE_IN + HOLD + FADE_OUT {
                        (1.0 - (e - FADE_IN - HOLD) / FADE_OUT, 1.0)
                    } else {
                        DestroyWindow(hwnd);
                        return 0;
                    };
                    SetLayeredWindowAttributes(hwnd, 0, (alpha * MAX_ALPHA) as u8, LWA_ALPHA);
                    let dy = ((1.0 - lift) * 10.0 * s.scale) as i32;
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        s.x,
                        s.y0 + dy,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Some(s) = state(hwnd) {
                    paint(hwnd, hdc, s);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_DESTROY => {
                let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
                if !p.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(p));
                }
                KillTimer(hwnd, 1);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    unsafe fn font(px: f32, weight: i32) -> HFONT {
        let face = wide("Microsoft YaHei UI");
        CreateFontW(
            -(px as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_DONTCARE) as u32,
            face.as_ptr(),
        )
    }

    unsafe fn paint(hwnd: HWND, hdc: HDC, s: &State) {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let k = s.scale;
        let (bg, border, fg, fg2) = if s.t.dark {
            (rgb(36, 36, 38), rgb(58, 58, 62), rgb(245, 245, 245), rgb(170, 170, 176))
        } else {
            (rgb(250, 250, 250), rgb(224, 224, 228), rgb(24, 24, 26), rgb(96, 96, 104))
        };
        let b = CreateSolidBrush(bg);
        FillRect(hdc, &rc, b);
        DeleteObject(b as _);
        let fb = CreateSolidBrush(border);
        FrameRect(hdc, &rc, fb);
        DeleteObject(fb as _);

        // accent dot
        let [r, g, bb] = s.t.accent;
        let ab = CreateSolidBrush(rgb(r, g, bb));
        let pen = CreatePen(PS_NULL, 0, 0);
        let old_b = SelectObject(hdc, ab as _);
        let old_p = SelectObject(hdc, pen as _);
        let cx = (22.0 * k) as i32;
        let cy = rc.bottom / 2;
        let rr = (5.0 * k) as i32;
        Ellipse(hdc, cx - rr, cy - rr, cx + rr + 1, cy + rr + 1);
        SelectObject(hdc, old_b);
        SelectObject(hdc, old_p);
        DeleteObject(ab as _);
        DeleteObject(pen as _);

        SetBkMode(hdc, TRANSPARENT as _);
        let left = (40.0 * k) as i32;
        let right = rc.right - (14.0 * k) as i32;

        let f1 = font(15.0 * k, 600);
        let old = SelectObject(hdc, f1 as _);
        SetTextColor(hdc, fg);
        let mut t1 = RECT { left, top: (13.0 * k) as i32, right, bottom: (36.0 * k) as i32 };
        let mut w1: Vec<u16> = s.t.title.encode_utf16().collect();
        DrawTextW(hdc, w1.as_mut_ptr(), w1.len() as i32, &mut t1, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);

        let f2 = font(12.5 * k, 400);
        SelectObject(hdc, f2 as _);
        SetTextColor(hdc, fg2);
        let mut t2 = RECT { left, top: (36.0 * k) as i32, right, bottom: (56.0 * k) as i32 };
        let mut w2: Vec<u16> = s.t.body.encode_utf16().collect();
        DrawTextW(hdc, w2.as_mut_ptr(), w2.len() as i32, &mut t2, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);

        SelectObject(hdc, old);
        DeleteObject(f1 as _);
        DeleteObject(f2 as _);
    }
}
